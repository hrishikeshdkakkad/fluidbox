//! Turning ledger events into terminal lines.
//!
//! One renderer serves `run`, `watch` and `show`, so a live run and a replayed
//! one read identically. It is a pure function of the event stream (plus the
//! tool calls it has seen requested), which is what makes it testable without
//! a control plane.
//!
//! A tool call arrives as two events — `tool.requested` then `tool.decision` —
//! and they are printed as ONE line, verdict first. The decision is the fact a
//! reader wants ("was this allowed, and by what?"); the request alone says
//! nothing until the gate has answered.

use crate::style;
use serde_json::Value;
use std::collections::HashMap;

/// The states a run never leaves (`SessionStatus::is_terminal` in core).
pub fn is_terminal(status: &str) -> bool {
    matches!(
        status,
        "completed" | "failed" | "cancelled" | "budget_exceeded"
    )
}

/// An approval the run is blocked on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingApproval {
    pub id: String,
    pub tool: String,
    pub summary: String,
}

/// What one event contributed.
#[derive(Debug, Default)]
pub struct Rendered {
    pub lines: Vec<String>,
    /// Set when the event moved the run to a new status.
    pub status: Option<String>,
    /// Set when the run started waiting on a human.
    pub approval_requested: Option<PendingApproval>,
    /// Set (to the approval id) when an approval was settled — by anyone.
    pub approval_decided: Option<String>,
}

pub struct Timeline {
    verbose: bool,
    /// Print the agent's messages whole: in a conversation they are the answer.
    whole_messages: bool,
    /// tool_call_id → (tool, one-line summary), held until the decision lands.
    requested: HashMap<String, (String, String)>,
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(|x| x.as_str()).unwrap_or("")
}

/// Collapse to one line and cap the length (on a character boundary).
pub fn clip(text: &str, max: usize) -> String {
    let one_line: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= max {
        one_line
    } else {
        let mut out: String = one_line.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// The run's own words. Kept short on purpose: the full text lives in the
/// `summary` artifact and in `fluidbox show`.
fn message_block(text: &str, max_lines: usize, max_cols: usize) -> Vec<String> {
    let mut lines: Vec<String> = text
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            if l.chars().count() > max_cols {
                let mut cut: String = l.chars().take(max_cols - 1).collect();
                cut.push('…');
                cut
            } else {
                l.to_string()
            }
        })
        .collect();
    if lines.len() > max_lines {
        let hidden = lines.len() - max_lines;
        lines.truncate(max_lines);
        lines.push(format!("… ({hidden} more lines)"));
    }
    lines
}

/// Why an ALLOWED call was allowed, when it was not simply policy.
pub fn allow_phrase(source: &str) -> String {
    match source {
        "human" => "approved by a human".into(),
        "session_scope" => "allowed by an earlier approve-for-this-run".into(),
        other => format!("allowed by {other}"),
    }
}

/// Who refused a call, as one clause: `denied by policy`, `denied by a human`…
/// `verdict` is spelled out for anything that is not a plain deny, so a
/// verdict this CLI has never heard of is shown rather than mislabelled.
pub fn refusal_phrase(verdict: &str, source: &str) -> String {
    let verb = if verdict == "deny" { "denied" } else { verdict };
    match source {
        "policy" => format!("{verb} by policy"),
        "human" => format!("{verb} by a human"),
        "autonomy_rewrite" => {
            format!("{verb} — it needs approval, and this run is autonomous")
        }
        "timeout" => format!("{verb} — the approval timed out"),
        "trust_tier" => format!("{verb} by the run's read-only trust tier"),
        "budget" => format!("{verb} — the run's budget is spent"),
        "capability" => format!("{verb} — not in the run's frozen tool set"),
        "binding" => format!("{verb} — its connection binding is missing or stale"),
        "schema" => format!("{verb} — arguments do not match the frozen tool schema"),
        other => format!("{verb} by {other}"),
    }
}

impl Timeline {
    pub fn new(verbose: bool) -> Self {
        Self {
            verbose,
            whole_messages: false,
            requested: HashMap::new(),
        }
    }

    pub fn with_whole_messages(mut self) -> Self {
        self.whole_messages = true;
        self
    }

    pub fn render(&mut self, ev: &Value) -> Rendered {
        let mut out = Rendered::default();
        let ty = ev
            .get("type")
            .and_then(|t| t.as_str())
            .or_else(|| ev.pointer("/payload/type").and_then(|t| t.as_str()))
            .unwrap_or("");
        let d = ev.pointer("/payload/data").unwrap_or(&Value::Null);

        match ty {
            "session.status_changed" => {
                let to = s(d, "to");
                let reason = s(d, "reason");
                let label = match to {
                    "completed" => style::green(to),
                    "failed" | "cancelled" | "budget_exceeded" => style::red(to),
                    "awaiting_approval" | "awaiting_authorization" | "queued" => style::yellow(to),
                    _ => style::bold(to),
                };
                let mut line = format!("  ● {label}");
                if !reason.is_empty() {
                    line.push_str(&format!(" — {}", clip(reason, 200)));
                }
                out.lines.push(line);
                out.status = Some(to.to_string());
            }
            "workspace.initialized" => {
                let mut line = "  ⬡ workspace ready".to_string();
                if let Some(files) = d.get("files").and_then(|f| f.as_u64()) {
                    line.push_str(&format!(" · {files} files"));
                }
                let base = s(d, "base_commit");
                if !base.is_empty() {
                    line.push_str(&format!(
                        " · base {}",
                        base.chars().take(7).collect::<String>()
                    ));
                }
                let repo = s(d, "repo");
                if !repo.is_empty() {
                    line.push_str(&format!(" · {repo}"));
                    let r = s(d, "ref");
                    if !r.is_empty() {
                        line.push_str(&format!(" @ {r}"));
                    }
                }
                out.lines.push(line);
            }
            "agent.message" => {
                let text = s(d, "text");
                if text.trim().is_empty() {
                    return out;
                }
                if s(d, "role") == "assistant" {
                    if self.whole_messages {
                        out.lines.push(String::new());
                        out.lines
                            .extend(text.trim().lines().map(|l| format!("  {}", l.trim_end())));
                        out.lines.push(String::new());
                        return out;
                    }
                    let block = if self.verbose {
                        message_block(text, 200, 400)
                    } else {
                        message_block(text, 4, 160)
                    };
                    for (i, l) in block.iter().enumerate() {
                        let gutter = if i == 0 {
                            "  agent │ "
                        } else {
                            "        │ "
                        };
                        out.lines.push(format!("{}{l}", style::bold(gutter)));
                    }
                } else {
                    // Harness/system notes: real, but not the agent talking.
                    out.lines
                        .push(style::dim(&format!("  · {}", clip(text, 160))));
                }
            }
            "tool.requested" => {
                self.requested.insert(
                    s(d, "tool_call_id").to_string(),
                    (s(d, "tool").to_string(), s(d, "summary").to_string()),
                );
            }
            "tool.decision" => {
                let (tool, summary) = self
                    .requested
                    .remove(s(d, "tool_call_id"))
                    .unwrap_or_else(|| (s(d, "tool").to_string(), String::new()));
                let verdict = s(d, "verdict");
                let source = s(d, "source");
                // The server summarizes file tools as `Edit: /path`; next to
                // the tool column that reads "Edit  Edit: /path".
                let summary = summary
                    .strip_prefix(&format!("{tool}: "))
                    .unwrap_or(&summary);
                let what = format!(
                    "{:<5} {}",
                    tool,
                    clip(summary, if self.verbose { 400 } else { 96 })
                );
                let what = what.trim_end();
                if verdict == "allow" {
                    let mut line = format!("  {} {what}", style::green("✓"));
                    if source != "policy" {
                        line.push_str(&style::dim(&format!("  ({})", allow_phrase(source))));
                    }
                    out.lines.push(line);
                } else {
                    let mut why = refusal_phrase(verdict, source);
                    // A human's "reason" is just their identity (`human:operator`),
                    // which the approval.decided line above already showed.
                    let reason = s(d, "reason");
                    if !reason.is_empty() && source != "human" {
                        why.push_str(&format!(": {}", clip(reason, 160)));
                    }
                    out.lines.push(format!(
                        "  {} {what}  {}",
                        style::red("✗"),
                        style::dim(&format!("— {why}"))
                    ));
                }
            }
            "tool.completed" => {
                if d.get("ok").and_then(|o| o.as_bool()) == Some(false) {
                    out.lines.push(style::dim(&format!(
                        "      ↳ {} reported an error: {}",
                        s(d, "tool"),
                        clip(s(d, "summary"), 160)
                    )));
                }
            }
            "tool.brokered" => {
                let ok = d.get("ok").and_then(|o| o.as_bool()).unwrap_or(false);
                let latency = d.get("latency_ms").and_then(|l| l.as_u64()).unwrap_or(0);
                let mut line = format!(
                    "      ↳ ran on the control plane via {} · {} · {latency} ms",
                    s(d, "server"),
                    if ok { "ok" } else { "failed" }
                );
                let err = s(d, "error");
                if !err.is_empty() {
                    line.push_str(&format!(" · {}", clip(err, 120)));
                }
                out.lines.push(style::dim(&line));
            }
            "approval.requested" => {
                let id = s(d, "approval_id").to_string();
                let tool = s(d, "tool").to_string();
                let summary = s(d, "summary").to_string();
                out.lines.push(format!(
                    "  {} {} {}",
                    style::yellow("⏸ APPROVAL NEEDED"),
                    style::bold(&tool),
                    clip(
                        summary
                            .strip_prefix(&format!("{tool}: "))
                            .unwrap_or(&summary),
                        200
                    )
                ));
                let mut why = "the policy sends this call to a human".to_string();
                let risk = s(d, "risk");
                if !risk.is_empty() {
                    why.push_str(&format!(" · risk: {}", clip(risk, 120)));
                }
                let expires = s(d, "expires_at");
                if !expires.is_empty() {
                    why.push_str(&format!(" · auto-denied at {}", expires_clock(expires)));
                }
                out.lines.push(style::dim(&format!("      {why}")));
                out.approval_requested = Some(PendingApproval { id, tool, summary });
            }
            "approval.decided" => {
                let decision = s(d, "decision");
                let by = s(d, "decided_by");
                let label = if decision.starts_with("approved") {
                    style::green(decision)
                } else {
                    style::red(decision)
                };
                out.lines.push(format!("  ▶ {label} by {by}"));
                out.approval_decided = Some(s(d, "approval_id").to_string());
            }
            "budget.exceeded" => {
                out.lines.push(style::yellow(&format!(
                    "  ⚠ budget exceeded: {} (limit {}, spent {})",
                    s(d, "budget"),
                    s(d, "limit"),
                    s(d, "spent")
                )));
            }
            "run.error" => {
                out.lines.push(format!(
                    "  {} {}",
                    style::red("✖"),
                    clip(s(d, "message"), 600)
                ));
            }
            "artifact.collected" => {
                let mut line = format!("  ⬡ {} collected", s(d, "kind"));
                if let Some(b) = d.get("bytes").and_then(|b| b.as_u64()) {
                    line.push_str(&format!(" · {b} bytes"));
                }
                if d.get("truncated").and_then(|t| t.as_bool()) == Some(true) {
                    line.push_str(" (truncated)");
                }
                out.lines.push(style::dim(&line));
            }
            "artifact.missing" => {
                out.lines.push(style::yellow(&format!(
                    "  ⚠ {} was not collected: {}",
                    s(d, "kind"),
                    clip(s(d, "reason"), 200)
                )));
            }
            "network.denied" => {
                out.lines.push(format!(
                    "  {} network {}:{} {}",
                    style::red("✗"),
                    s(d, "target"),
                    d.get("port").and_then(|p| p.as_u64()).unwrap_or(0),
                    style::dim(&format!("— {}", s(d, "decision")))
                ));
            }
            "model.response" if self.verbose => {
                out.lines.push(style::dim(&format!(
                    "      ~ {} · in {} · out {} · ${:.4}",
                    s(d, "model"),
                    d.get("input_tokens").and_then(|t| t.as_u64()).unwrap_or(0),
                    d.get("output_tokens").and_then(|t| t.as_u64()).unwrap_or(0),
                    d.get("cost_usd").and_then(|c| c.as_f64()).unwrap_or(0.0)
                )));
            }
            "" => {}
            other if self.verbose => out.lines.push(style::dim(&format!("  · {other}"))),
            _ => {}
        }
        out
    }
}

/// `2026-12-09T03:17:36.821971Z` → `03:17:36Z`. The date is noise on a line
/// about something that happens within minutes; an unparseable value is
/// passed through rather than hidden.
fn expires_clock(rfc3339: &str) -> String {
    match rfc3339.split_once('T') {
        Some((_, time)) if time.len() >= 8 => format!("{}Z", &time[..8]),
        _ => rfc3339.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ev(ty: &str, data: Value) -> Value {
        json!({ "seq": 1, "type": ty, "actor": "system", "payload": { "type": ty, "data": data } })
    }

    fn plain() -> Timeline {
        style::set_enabled(false);
        Timeline::new(false)
    }

    #[test]
    fn a_tool_call_prints_once_verdict_first_when_the_decision_lands() {
        let mut t = plain();
        let req = t.render(&ev(
            "tool.requested",
            json!({ "tool_call_id": "tu_1", "tool": "Bash", "summary": "npm test", "input_digest": "x" }),
        ));
        assert!(req.lines.is_empty(), "a request alone says nothing yet");
        let dec = t.render(&ev(
            "tool.decision",
            json!({ "tool_call_id": "tu_1", "tool": "Bash", "verdict": "allow", "source": "policy" }),
        ));
        assert_eq!(dec.lines, vec!["  ✓ Bash  npm test"]);
    }

    #[test]
    fn a_file_tool_summary_does_not_repeat_the_tool_name() {
        let mut t = plain();
        t.render(&ev(
            "tool.requested",
            json!({ "tool_call_id": "tu_e", "tool": "Edit", "summary": "Edit: /workspace/src/cart.js" }),
        ));
        let dec = t.render(&ev(
            "tool.decision",
            json!({ "tool_call_id": "tu_e", "tool": "Edit", "verdict": "allow", "source": "policy" }),
        ));
        assert_eq!(dec.lines, vec!["  ✓ Edit  /workspace/src/cart.js"]);
    }

    #[test]
    fn a_denial_says_who_denied_it_and_why() {
        let mut t = plain();
        t.render(&ev(
            "tool.requested",
            json!({ "tool_call_id": "tu_2", "tool": "Bash", "summary": "curl -s https://example.com" }),
        ));
        let dec = t.render(&ev(
            "tool.decision",
            json!({ "tool_call_id": "tu_2", "tool": "Bash", "verdict": "deny", "source": "policy",
                    "reason": "shell command matches deny pattern \"\\\\bcurl\\\\b\"" }),
        ));
        assert_eq!(dec.lines.len(), 1);
        let line = &dec.lines[0];
        assert!(
            line.starts_with("  ✗ Bash  curl -s https://example.com"),
            "{line}"
        );
        assert!(
            line.contains("— denied by policy: shell command matches deny pattern"),
            "{line}"
        );
    }

    #[test]
    fn a_human_approved_call_is_marked_as_such() {
        let mut t = plain();
        t.render(&ev(
            "tool.requested",
            json!({ "tool_call_id": "tu_3", "tool": "Bash", "summary": "./deploy.sh" }),
        ));
        let dec = t.render(&ev(
            "tool.decision",
            json!({ "tool_call_id": "tu_3", "tool": "Bash", "verdict": "allow", "source": "human",
                    "reason": "human:operator" }),
        ));
        assert_eq!(
            dec.lines,
            vec!["  ✓ Bash  ./deploy.sh  (approved by a human)"]
        );
    }

    #[test]
    fn a_human_denial_reads_as_one_clause() {
        let mut t = plain();
        t.render(&ev(
            "tool.requested",
            json!({ "tool_call_id": "tu_h", "tool": "Bash", "summary": "uname -s" }),
        ));
        let dec = t.render(&ev(
            "tool.decision",
            json!({ "tool_call_id": "tu_h", "tool": "Bash", "verdict": "deny", "source": "human",
                    "reason": "human:operator" }),
        ));
        assert_eq!(dec.lines, vec!["  ✗ Bash  uname -s  — denied by a human"]);
    }

    #[test]
    fn an_autonomous_rewrite_explains_itself() {
        let mut t = plain();
        let dec = t.render(&ev(
            "tool.decision",
            json!({ "tool_call_id": "tu_4", "tool": "Bash", "verdict": "deny",
                    "source": "autonomy_rewrite", "original_verdict": "require_approval" }),
        ));
        assert!(
            dec.lines[0].contains("it needs approval, and this run is autonomous"),
            "{:?}",
            dec.lines
        );
    }

    #[test]
    fn an_approval_request_surfaces_the_id_the_caller_must_act_on() {
        let mut t = plain();
        let r = t.render(&ev(
            "approval.requested",
            json!({ "approval_id": "01a258cb-0000-7000-8000-000000000001", "tool_call_id": "tu_5",
                    "tool": "Bash", "summary": "./deploy.sh", "risk": null,
                    "expires_at": "2026-12-09T03:17:36.821971Z" }),
        ));
        assert_eq!(r.lines[0], "  ⏸ APPROVAL NEEDED Bash ./deploy.sh");
        assert!(
            r.lines[1].contains("auto-denied at 03:17:36Z"),
            "{:?}",
            r.lines
        );
        assert_eq!(
            r.approval_requested,
            Some(PendingApproval {
                id: "01a258cb-0000-7000-8000-000000000001".into(),
                tool: "Bash".into(),
                summary: "./deploy.sh".into(),
            })
        );
        let done = t.render(&ev(
            "approval.decided",
            json!({ "approval_id": "01a258cb-0000-7000-8000-000000000001", "tool_call_id": "tu_5",
                    "decision": "approved_once", "decided_by": "operator" }),
        ));
        assert_eq!(done.lines, vec!["  ▶ approved_once by operator"]);
        assert_eq!(
            done.approval_decided.as_deref(),
            Some("01a258cb-0000-7000-8000-000000000001")
        );
    }

    #[test]
    fn status_changes_report_the_new_status_and_only_four_are_terminal() {
        let mut t = plain();
        let r = t.render(&ev(
            "session.status_changed",
            json!({ "from": "running", "to": "finalizing", "reason": null }),
        ));
        assert_eq!(r.lines, vec!["  ● finalizing"]);
        assert_eq!(r.status.as_deref(), Some("finalizing"));
        for (status, terminal) in [
            ("completed", true),
            ("failed", true),
            ("cancelled", true),
            ("budget_exceeded", true),
            ("finalizing", false),
            ("cancelling", false),
            ("awaiting_approval", false),
            ("queued", false),
        ] {
            assert_eq!(is_terminal(status), terminal, "{status}");
        }
    }

    #[test]
    fn a_failure_reason_rides_the_status_line() {
        let mut t = plain();
        let r = t.render(&ev(
            "session.status_changed",
            json!({ "from": "finalizing", "to": "failed", "reason": "provider error: no such image" }),
        ));
        assert_eq!(r.lines, vec!["  ● failed — provider error: no such image"]);
    }

    #[test]
    fn agent_text_is_bounded_and_harness_notes_are_kept_apart() {
        let mut t = plain();
        let long = (1..=12)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let r = t.render(&ev(
            "agent.message",
            json!({ "role": "assistant", "text": long }),
        ));
        assert_eq!(r.lines.len(), 5, "four lines plus the elision marker");
        assert_eq!(r.lines[0], "  agent │ line 1");
        assert_eq!(r.lines[1], "        │ line 2");
        assert_eq!(r.lines[4], "        │ … (8 more lines)");

        let note = t.render(&ev(
            "agent.message",
            json!({ "role": "system", "text": "sandbox launched (71e0bb22d4a0)" }),
        ));
        assert_eq!(note.lines, vec!["  · sandbox launched (71e0bb22d4a0)"]);
    }

    #[test]
    fn model_requests_and_bookkeeping_are_quiet_unless_verbose() {
        let model = ev(
            "model.response",
            json!({ "model": "claude-haiku-4-5", "input_tokens": 521, "output_tokens": 12,
                    "cache_read_tokens": 0, "cache_write_tokens": 0, "cost_usd": 0.0006 }),
        );
        let mut quiet = plain();
        assert!(quiet.render(&model).lines.is_empty());
        assert!(quiet
            .render(&ev("capability.frozen", json!({})))
            .lines
            .is_empty());
        let mut loud = Timeline::new(true);
        assert_eq!(
            loud.render(&model).lines,
            vec!["      ~ claude-haiku-4-5 · in 521 · out 12 · $0.0006"]
        );
        assert_eq!(
            loud.render(&ev("capability.frozen", json!({}))).lines,
            vec!["  · capability.frozen"]
        );
    }

    #[test]
    fn clip_collapses_whitespace_and_respects_character_boundaries() {
        assert_eq!(clip("a\n  b\tc", 10), "a b c");
        assert_eq!(clip("héllo wörld", 6), "héllo…");
        assert_eq!(clip("short", 5), "short");
    }
}
