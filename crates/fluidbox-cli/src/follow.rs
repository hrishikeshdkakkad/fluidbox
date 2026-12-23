//! Following a run to its end.
//!
//! The stream is the same SSE endpoint the dashboard reads, and it is resumable
//! by ledger `seq`, so a dropped connection is survivable: reconnect with
//! `Last-Event-ID` and nothing is lost or repeated. The old loop returned `Ok`
//! the moment the stream closed, which made "the server restarted" look exactly
//! like "the run finished" — and exited 0 either way.
//!
//! Approvals are answered HERE when someone is at the keyboard. A run paused on
//! a human is the one moment the developer must act, and making them open a
//! second terminal to do it is how a first run stalls.

use crate::answers::Answers;
use crate::client::Client;
use crate::style;
use crate::timeline::{is_terminal, PendingApproval, Timeline};
use anyhow::{anyhow, Result};
use futures::StreamExt;
use serde_json::{json, Value};
use std::io::Write;
use std::time::{Duration, Instant};

pub struct FollowOpts {
    pub verbose: bool,
    /// A person can answer approval prompts on stdin.
    pub interactive: bool,
}

/// Consecutive failed (re)connects before giving up. The run itself is
/// unaffected — it lives on the control plane.
const MAX_RECONNECTS: u32 = 30;

/// The pure half of the loop: fold events into lines and state.
pub struct Follower {
    timeline: Timeline,
    pub last_seq: i64,
    pub status: String,
    pub pending: Option<PendingApproval>,
    status_since: Instant,
    hinted: bool,
}

/// What handling one event asks the caller to do.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Step {
    pub lines: Vec<String>,
    /// The run reached this terminal status.
    pub terminal: Option<String>,
    /// A new approval is waiting: prompt for it.
    pub prompt: Option<PendingApproval>,
}

impl Follower {
    pub fn new(verbose: bool) -> Self {
        Self {
            timeline: Timeline::new(verbose),
            last_seq: 0,
            status: String::new(),
            pending: None,
            status_since: Instant::now(),
            hinted: false,
        }
    }

    /// For the interactive session: the agent's messages in full.
    pub fn conversation() -> Self {
        Self {
            timeline: Timeline::new(false).with_whole_messages(),
            ..Self::new(false)
        }
    }

    pub fn on_event(&mut self, ev: &Value) -> Step {
        let mut step = Step::default();
        // The stream and the catch-up poll overlap by design; `seq` is the
        // gapless per-run order, so anything at or below the cursor is a repeat.
        if let Some(seq) = ev.get("seq").and_then(|s| s.as_i64()) {
            if seq <= self.last_seq {
                return step;
            }
            self.last_seq = seq;
        }
        let rendered = self.timeline.render(ev);
        step.lines = rendered.lines;
        if let Some(approval) = rendered.approval_requested {
            self.pending = Some(approval.clone());
            step.prompt = Some(approval);
        }
        if let Some(id) = rendered.approval_decided {
            if self.pending.as_ref().is_some_and(|p| p.id == id) {
                self.pending = None;
            }
        }
        if let Some(status) = rendered.status {
            self.status = status.clone();
            self.status_since = Instant::now();
            self.hinted = false;
            if is_terminal(&status) {
                step.terminal = Some(status);
            }
        }
        step
    }

    /// One line for a state that has lasted suspiciously long — said once.
    pub fn stall_hint(&mut self, cli: &str) -> Option<String> {
        if self.hinted {
            return None;
        }
        let waited = self.status_since.elapsed();
        let hint = match self.status.as_str() {
            "provisioning" if waited > Duration::from_secs(20) => {
                "still provisioning — if the runner image is not on this machine yet, Docker is pulling it".to_string()
            }
            "queued" if waited > Duration::from_secs(10) => {
                "queued — waiting for a capacity slot (FLUIDBOX_MAX_CONCURRENT_RUNS)".to_string()
            }
            "finalizing" if waited > Duration::from_secs(30) => {
                "still finalizing — the control plane is collecting the diff and removing the sandbox. \
                 If this never ends it cannot reach its sandbox runtime; check the control plane log"
                    .to_string()
            }
            "awaiting_approval" if waited > Duration::from_secs(45) => match &self.pending {
                Some(p) => format!(
                    "still waiting for a decision on {} — {cli} approve {}   or   {cli} deny {}",
                    p.tool, p.id, p.id
                ),
                None => return None,
            },
            _ => return None,
        };
        self.hinted = true;
        Some(style::dim(&format!("  … {hint}")))
    }
}

/// Split complete SSE frames (terminated by a blank line) off the front of
/// `buf`, returning the JSON payload of each `data:` line. Works on bytes so a
/// multi-byte character split across two network chunks is never mangled.
pub fn take_events(buf: &mut Vec<u8>) -> Vec<Value> {
    let mut out = Vec::new();
    while let Some(pos) = buf.windows(2).position(|w| w == b"\n\n") {
        let frame: Vec<u8> = buf.drain(..pos + 2).collect();
        let text = String::from_utf8_lossy(&frame);
        for line in text.lines() {
            if let Some(data) = line.strip_prefix("data:") {
                if let Ok(ev) = serde_json::from_str::<Value>(data.trim()) {
                    out.push(ev);
                }
            }
        }
    }
    out
}

/// What a typed answer means. `None` = not an answer; ask again.
pub fn parse_answer(line: &str) -> Option<&'static str> {
    match line.trim().to_ascii_lowercase().as_str() {
        "a" | "y" | "yes" | "approve" => Some("approved_once"),
        "s" | "session" | "always" => Some("approved_session"),
        "d" | "n" | "no" | "deny" => Some("denied"),
        _ => None,
    }
}

fn print_prompt(approval: &PendingApproval, cli: &str, interactive: bool) {
    if interactive {
        print!(
            "      {}  →  ",
            style::bold("[a] approve once   [s] approve for the rest of this run   [d] deny")
        );
        let _ = std::io::stdout().flush();
    } else {
        println!(
            "      approve:  {cli} approve {}      {}",
            approval.id,
            style::dim("(--session allows it for the rest of this run)")
        );
        println!("      deny:     {cli} deny {}", approval.id);
    }
}

async fn next_answer(answers: &mut Option<Answers>) -> Option<String> {
    match answers {
        Some(a) => a.next().await,
        None => std::future::pending().await,
    }
}

/// Follow `id` until it reaches a terminal status; returns that status.
pub async fn follow(client: &Client, id: &str, opts: &FollowOpts) -> Result<String> {
    follow_from(client, id, opts, &mut Follower::new(opts.verbose)).await
}

/// [`follow`], continuing from where `f` stopped. Dropping the future is safe:
/// `f` moves past an event only as it prints it, so following again with the
/// same `f` repeats nothing and loses nothing.
pub async fn follow_from(
    client: &Client,
    id: &str,
    opts: &FollowOpts,
    f: &mut Follower,
) -> Result<String> {
    // Open exactly while an approval is waiting on this terminal.
    let mut answers: Option<Answers> = None;
    if let Some(approval) = f.pending.clone() {
        print_prompt(&approval, &client.cli, opts.interactive);
        answers = opts.interactive.then(Answers::open);
    }
    let mut failures: u32 = 0;

    loop {
        match client.open_stream(id, f.last_seq).await {
            Ok(res) => {
                let mut stream = res.bytes_stream();
                let mut buf: Vec<u8> = Vec::new();
                let mut tick = tokio::time::interval(Duration::from_secs(1));
                loop {
                    tokio::select! {
                        chunk = stream.next() => match chunk {
                            Some(Ok(bytes)) => {
                                failures = 0;
                                buf.extend_from_slice(&bytes);
                                for ev in take_events(&mut buf) {
                                    let step = f.on_event(&ev);
                                    for line in &step.lines {
                                        println!("{line}");
                                    }
                                    if let Some(approval) = &step.prompt {
                                        print_prompt(approval, &client.cli, opts.interactive);
                                        drop(answers.take());
                                        answers = opts.interactive.then(Answers::open);
                                    }
                                    if f.pending.is_none() {
                                        answers = None;
                                    }
                                    if let Some(status) = step.terminal {
                                        return Ok(status);
                                    }
                                }
                            }
                            // Stream error or clean close: decide below.
                            Some(Err(_)) | None => break,
                        },
                        line = next_answer(&mut answers), if f.pending.is_some() => {
                            let Some(line) = line else { answers = None; continue };
                            let Some(approval) = f.pending.clone() else { continue };
                            match parse_answer(&line) {
                                Some(decision) => {
                                    let path = format!("/v1/approvals/{}/decision", approval.id);
                                    if let Err(e) = client.post(&path, json!({ "decision": decision })).await {
                                        println!("      {} {e}", style::red("could not record that:"));
                                        print_prompt(&approval, &client.cli, true);
                                    }
                                    // The ledger's approval.decided event confirms it.
                                }
                                None => print_prompt(&approval, &client.cli, true),
                            }
                        },
                        _ = tick.tick() => {
                            if let Some(hint) = f.stall_hint(&client.cli) {
                                println!("{hint}");
                            }
                        }
                    }
                }
            }
            Err(e) => {
                failures += 1;
                if failures > MAX_RECONNECTS {
                    return Err(e);
                }
            }
        }

        // The stream ended without a terminal event. Either the run finished
        // while we were disconnected, or the control plane went away.
        if let Ok(res) = client.get(&format!("/v1/sessions/{id}")).await {
            let status = res
                .pointer("/session/status")
                .and_then(|s| s.as_str())
                .unwrap_or("")
                .to_string();
            if is_terminal(&status) {
                // Print whatever the stream had not delivered yet.
                let path = format!("/v1/sessions/{id}/events?after={}&limit=500", f.last_seq);
                if let Ok(rest) = client.get(&path).await {
                    for ev in rest["events"].as_array().cloned().unwrap_or_default() {
                        for line in f.on_event(&ev).lines {
                            println!("{line}");
                        }
                    }
                }
                return Ok(status);
            }
            failures = 0;
        } else {
            failures += 1;
            if failures > MAX_RECONNECTS {
                return Err(anyhow!(
                    "lost the connection to the control plane at {} and could not get it back.\n  \
                     The run is unaffected — it lives on the control plane. Reattach with:  {} watch {id}",
                    client.url,
                    client.cli
                ));
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(seq: i64, ty: &str, data: Value) -> Value {
        json!({ "seq": seq, "type": ty, "payload": { "type": ty, "data": data } })
    }

    fn follower() -> Follower {
        style::set_enabled(false);
        Follower::new(false)
    }

    #[test]
    fn frames_are_split_on_blank_lines_and_partial_frames_wait() {
        let mut buf =
            b"id: 1\ndata: {\"seq\":1,\"type\":\"a\"}\n\n: keep-alive\n\nid: 2\ndata: {\"seq\":2"
                .to_vec();
        let got = take_events(&mut buf);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0]["seq"], 1);
        assert_eq!(
            buf,
            b"id: 2\ndata: {\"seq\":2".to_vec(),
            "the partial frame stays buffered"
        );
        buf.extend_from_slice(b",\"type\":\"b\"}\n\n");
        let got = take_events(&mut buf);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0]["type"], "b");
        assert!(buf.is_empty());
    }

    #[test]
    fn a_multibyte_character_split_across_chunks_survives() {
        let frame =
            "data: {\"seq\":1,\"type\":\"agent.message\",\"text\":\"✅ done\"}\n\n".as_bytes();
        // Cut inside the three-byte ✅.
        let cut = frame.iter().position(|b| *b == 0xE2).unwrap() + 1;
        let mut buf = frame[..cut].to_vec();
        assert!(take_events(&mut buf).is_empty());
        buf.extend_from_slice(&frame[cut..]);
        let got = take_events(&mut buf);
        assert_eq!(got[0]["text"], "✅ done");
    }

    #[test]
    fn a_replayed_event_is_ignored_so_reconnects_never_double_print() {
        let mut f = follower();
        let first = ev(
            7,
            "session.status_changed",
            json!({ "from": "created", "to": "running" }),
        );
        assert_eq!(f.on_event(&first).lines.len(), 1);
        assert_eq!(
            f.on_event(&first),
            Step::default(),
            "same seq again: nothing"
        );
        let older = ev(
            3,
            "session.status_changed",
            json!({ "from": "x", "to": "failed" }),
        );
        assert_eq!(
            f.on_event(&older),
            Step::default(),
            "an older seq cannot end the run"
        );
        assert_eq!(f.last_seq, 7);
    }

    #[test]
    fn only_a_terminal_status_ends_the_follow() {
        let mut f = follower();
        let step = f.on_event(&ev(
            1,
            "session.status_changed",
            json!({ "from": "running", "to": "finalizing" }),
        ));
        assert_eq!(step.terminal, None);
        let step = f.on_event(&ev(
            2,
            "session.status_changed",
            json!({ "from": "finalizing", "to": "completed" }),
        ));
        assert_eq!(step.terminal.as_deref(), Some("completed"));
    }

    #[test]
    fn an_approval_becomes_pending_and_clears_when_anyone_settles_it() {
        let mut f = follower();
        let step = f.on_event(&ev(
            1,
            "approval.requested",
            json!({ "approval_id": "ap-1", "tool_call_id": "tu_1", "tool": "Bash", "summary": "./deploy.sh" }),
        ));
        assert_eq!(step.prompt.as_ref().map(|p| p.id.as_str()), Some("ap-1"));
        assert!(f.pending.is_some());
        // A different approval settling does not clear this one.
        f.on_event(&ev(
            2,
            "approval.decided",
            json!({ "approval_id": "ap-0", "decision": "denied", "decided_by": "x" }),
        ));
        assert!(f.pending.is_some());
        // Decided from the dashboard, another terminal, or the TTL — all the same event.
        f.on_event(&ev(
            3,
            "approval.decided",
            json!({ "approval_id": "ap-1", "decision": "approved_once", "decided_by": "operator" }),
        ));
        assert!(f.pending.is_none());
    }

    #[test]
    fn answers_are_explicit_and_anything_else_asks_again() {
        assert_eq!(parse_answer("a"), Some("approved_once"));
        assert_eq!(parse_answer(" Y "), Some("approved_once"));
        assert_eq!(parse_answer("s"), Some("approved_session"));
        assert_eq!(parse_answer("d"), Some("denied"));
        assert_eq!(parse_answer("no"), Some("denied"));
        // An empty line (a stray Enter) must never approve anything.
        assert_eq!(parse_answer(""), None);
        assert_eq!(parse_answer("ok sure"), None);
    }

    #[test]
    fn a_stall_hint_is_said_once_per_status() {
        let mut f = follower();
        f.on_event(&ev(
            1,
            "session.status_changed",
            json!({ "from": "running", "to": "finalizing" }),
        ));
        assert_eq!(f.stall_hint("fluidbox"), None, "not stalled yet");
        f.status_since = Instant::now() - Duration::from_secs(31);
        let hint = f
            .stall_hint("fluidbox")
            .expect("a hint after 30s of finalizing");
        assert!(hint.contains("still finalizing"), "{hint}");
        assert_eq!(f.stall_hint("fluidbox"), None, "and only once");
    }
}
