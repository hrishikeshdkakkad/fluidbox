//! The commands that read runs and take their results, shared by the
//! subcommands and the interactive session so the two cannot drift.

use crate::client::Client;
use crate::summary::{self, DiffState, RunView};
use crate::{apply, style, timeline};
use anyhow::{anyhow, Context, Result};
use serde_json::Value;

pub fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(|x| x.as_str()).unwrap_or("")
}

/// A full session id from what the user typed: nothing (the latest run), a
/// full UUID, or an unambiguous prefix of a recent one.
pub async fn resolve_id(client: &Client, given: Option<&str>) -> Result<String> {
    let given = given.map(str::trim).filter(|s| !s.is_empty());
    if let Some(id) = given {
        if id.len() == 36 {
            return Ok(id.to_string());
        }
    }
    let res = client.get("/v1/sessions?limit=100").await?;
    let sessions = res["sessions"].as_array().cloned().unwrap_or_default();
    match given {
        None => sessions
            .first()
            .map(|s| str_of(s, "id").to_string())
            .filter(|id| !id.is_empty())
            .ok_or_else(|| {
                anyhow!(
                    "there are no runs yet. Start one:  {} run --repo <path> --task \"…\"",
                    client.cli
                )
            }),
        Some(prefix) => {
            let hits: Vec<&str> = sessions
                .iter()
                .map(|s| str_of(s, "id"))
                .filter(|id| id.starts_with(prefix))
                .collect();
            match hits.as_slice() {
                [one] => Ok(one.to_string()),
                [] => Err(anyhow!(
                    "no recent run has an id starting with '{prefix}' (see: {} sessions)",
                    client.cli
                )),
                many => Err(anyhow!(
                    "'{prefix}' matches {} runs — use more of the id:\n  {}",
                    many.len(),
                    many.join("\n  ")
                )),
            }
        }
    }
}

/// The run's whole ledger, in `seq` order.
async fn all_events(client: &Client, id: &str) -> Result<Vec<Value>> {
    let mut events: Vec<Value> = Vec::new();
    let mut after: i64 = 0;
    loop {
        let res = client
            .get(&format!("/v1/sessions/{id}/events?after={after}&limit=500"))
            .await?;
        let page = res["events"].as_array().cloned().unwrap_or_default();
        let n = page.len();
        if let Some(last) = page
            .last()
            .and_then(|e| e.get("seq"))
            .and_then(|s| s.as_i64())
        {
            after = last;
        }
        events.extend(page);
        if n < 500 {
            return Ok(events);
        }
    }
}

enum Diff {
    Patch(String),
    Missing(String),
    Absent,
}

async fn load_diff(client: &Client, id: &str, events: &[Value]) -> Result<Diff> {
    let res = client.get(&format!("/v1/sessions/{id}/artifacts")).await?;
    let diff_id = res["artifacts"]
        .as_array()
        .and_then(|a| a.iter().find(|x| str_of(x, "kind") == "diff"))
        .map(|a| str_of(a, "id").to_string());
    if let Some(aid) = diff_id {
        let art = client
            .get(&format!("/v1/sessions/{id}/artifacts/{aid}"))
            .await?;
        let content = art.pointer("/artifact/content").and_then(Value::as_str);
        return Ok(classify_diff(content, events));
    }
    Ok(classify_diff(None, events))
}

fn classify_diff(content: Option<&str>, events: &[Value]) -> Diff {
    // The collector can upgrade a missing marker to a real patch on retry.
    // In that case the old event must not eclipse the newer artifact.
    let marker = content
        .and_then(|text| text.strip_prefix("(diff unavailable: "))
        .and_then(|reason| reason.strip_suffix(')'));
    if let (Some(patch), None) = (content, marker) {
        return Diff::Patch(patch.to_owned());
    }
    let missing = events.iter().rev().find_map(|ev| {
        let d = ev.pointer("/payload/data")?;
        (str_of(ev, "type") == "artifact.missing" && str_of(d, "kind") == "diff")
            .then(|| str_of(d, "reason"))
    });
    match missing.or(marker) {
        Some(reason) => Diff::Missing(reason.to_owned()),
        None => Diff::Absent,
    }
}

/// Read the run back and print its full summary.
/// Returns the status it found.
pub async fn print_summary(client: &Client, id: &str, suggest_show: bool) -> Result<String> {
    print_result(client, id, suggest_show, false).await
}

pub async fn print_outcome(client: &Client, id: &str) -> Result<String> {
    print_result(client, id, false, true).await
}

async fn print_result(
    client: &Client,
    id: &str,
    suggest_show: bool,
    one_line: bool,
) -> Result<String> {
    let res = client.get(&format!("/v1/sessions/{id}")).await?;
    let events = all_events(client, id).await?;
    let diff = load_diff(client, id, &events).await?;
    let view = RunView {
        session: &res["session"],
        usage: &res["usage"],
        events: &events,
        diff: match &diff {
            Diff::Patch(p) => DiffState::Patch(p),
            Diff::Missing(r) => DiffState::Missing(r.clone()),
            Diff::Absent => DiffState::Absent,
        },
        suggest_show,
    };
    if one_line {
        println!("{}", summary::render_outcome(&view));
    } else {
        for line in summary::render_summary(&view, &client.cli) {
            println!("{line}");
        }
    }
    Ok(res
        .pointer("/session/status")
        .and_then(|s| s.as_str())
        .unwrap_or("")
        .to_string())
}

fn age(created_at: &str) -> String {
    let Ok(t) = chrono::DateTime::parse_from_rfc3339(created_at) else {
        return String::new();
    };
    let secs = (chrono::Utc::now() - t.with_timezone(&chrono::Utc)).num_seconds();
    match secs {
        s if s < 60 => "just now".into(),
        s if s < 3600 => format!("{}m ago", s / 60),
        s if s < 86_400 => format!("{}h ago", s / 3600),
        s => format!("{}d ago", s / 86_400),
    }
}

const AGENT_PAGE_SIZE: usize = 50;

/// Older servers ignore limit and offset. Stop when a full page repeats,
/// and keep the server's name ordering when page boundaries overlap.
fn append_agent_page(
    rows: &mut Vec<Value>,
    seen: &mut std::collections::HashSet<String>,
    response: &Value,
) -> Result<bool> {
    let page = response["agents"]
        .as_array()
        .context("missing agent list")?;
    let before = rows.len();
    for agent in page {
        let id = agent["id"].as_str().context("missing agent id")?;
        if seen.insert(id.to_owned()) {
            rows.push(agent.clone());
        }
    }
    Ok(page.len() == AGENT_PAGE_SIZE && rows.len() > before)
}

/// Every agent, across pages.
pub async fn list_agents(client: &Client) -> Result<Vec<Value>> {
    let mut agents = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for offset in (0usize..).step_by(AGENT_PAGE_SIZE) {
        let res = client
            .get(&format!(
                "/v1/agents?limit={AGENT_PAGE_SIZE}&offset={offset}"
            ))
            .await?;
        if !append_agent_page(&mut agents, &mut seen, &res)? {
            break;
        }
    }
    Ok(agents)
}

pub async fn list_runs(client: &Client) -> Result<()> {
    let res = client.get("/v1/sessions?limit=20").await?;
    let list = res["sessions"].as_array().cloned().unwrap_or_default();
    if list.is_empty() {
        println!(
            "(no runs yet — start one:  {} run --repo <path> --task \"…\")",
            client.cli
        );
    }
    for s in list {
        println!(
            "{}  {:<18}  {:>8}  {}",
            str_of(&s, "id"),
            str_of(&s, "status"),
            age(str_of(&s, "created_at")),
            timeline::clip(str_of(&s, "task"), 60)
        );
    }
    Ok(())
}

pub async fn show(client: &Client, id: Option<&str>, verbose: bool) -> Result<()> {
    let id = resolve_id(client, id).await?;
    let res = client.get(&format!("/v1/sessions/{id}")).await?;
    let session = &res["session"];
    println!(
        "{} {id}  {}  {}",
        style::bold("run"),
        str_of(session, "status"),
        style::dim(&age(str_of(session, "created_at")))
    );
    for line in summary::render_header(session) {
        println!("{line}");
    }
    println!();
    let mut tl = timeline::Timeline::new(verbose);
    for ev in all_events(client, &id).await? {
        for line in tl.render(&ev).lines {
            println!("{line}");
        }
    }
    print_summary(client, &id, false).await?;
    Ok(())
}

pub async fn diff(client: &Client, id: Option<&str>) -> Result<()> {
    let id = resolve_id(client, id).await?;
    let events = all_events(client, &id).await?;
    match load_diff(client, &id, &events).await? {
        Diff::Patch(patch) if patch.trim().is_empty() => {
            eprintln!("run {id} changed no files");
        }
        Diff::Patch(patch) => {
            // Raw and unstyled: this output is meant for `git apply`.
            print!("{patch}");
            if !patch.ends_with('\n') {
                println!();
            }
        }
        Diff::Missing(reason) => {
            return Err(anyhow!("run {id}: the diff was not collected — {reason}"));
        }
        Diff::Absent => {
            return Err(anyhow!(
                "run {id} has no diff yet (it is collected when the run ends — see: {} show {id})",
                client.cli
            ));
        }
    }
    Ok(())
}

/// Write a run's diff into `to`, or into the local folder the run copied.
pub async fn apply(
    client: &Client,
    id: Option<&str>,
    to: Option<String>,
    check: bool,
) -> Result<()> {
    let id = resolve_id(client, id).await?;
    let res = client.get(&format!("/v1/sessions/{id}")).await?;
    let ws = res
        .pointer("/session/run_spec/workspace")
        .unwrap_or(&Value::Null);
    let target = match to {
        Some(dir) => dir,
        None if str_of(ws, "kind") == "local_copy" && !str_of(ws, "path").is_empty() => {
            str_of(ws, "path").to_string()
        }
        None => {
            return Err(anyhow!(
                "run {id} did not copy a local directory, so there is no default place \
                 to apply its diff. Say where:  {} apply {id} --to <checkout>",
                client.cli
            ))
        }
    };
    let dir = std::fs::canonicalize(&target).with_context(|| format!("{target} not found"))?;
    let events = all_events(client, &id).await?;
    let patch = match load_diff(client, &id, &events).await? {
        Diff::Patch(patch) if patch.trim().is_empty() => {
            println!("run {id} changed no files — nothing to apply");
            return Ok(());
        }
        Diff::Patch(patch) => patch,
        Diff::Missing(reason) => {
            return Err(anyhow!("run {id}: the diff was not collected — {reason}"));
        }
        Diff::Absent => {
            return Err(anyhow!(
                "run {id} has no diff yet (it is collected when the run ends)"
            ));
        }
    };
    apply::apply_patch(&dir, &patch, check)?;
    let stat = summary::diffstat(&patch);
    println!(
        "{} {} {} {}",
        style::green("✔"),
        if check {
            "applies cleanly to"
        } else {
            "applied to"
        },
        dir.display(),
        style::dim(&format!("(+{} −{})", stat.added(), stat.removed()))
    );
    for f in &stat.files {
        println!("    {} {}", f.kind, f.path);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn agent_pages_preserve_order_and_terminate_on_repeated_or_short_pages() {
        let mut rows = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let first =
            json!({"agents": (0..50).map(|i|json!({"id":i.to_string()})).collect::<Vec<_>>()});
        assert!(append_agent_page(&mut rows, &mut seen, &first).unwrap());
        assert!(!append_agent_page(&mut rows, &mut seen, &first).unwrap());
        let last = json!({"agents": [{"id":"49"},{"id":"50"}]});
        assert!(!append_agent_page(&mut rows, &mut seen, &last).unwrap());
        assert_eq!(rows.len(), 51);
        assert_eq!(rows[0]["id"], "0");
        assert_eq!(rows[50]["id"], "50");
        assert!(append_agent_page(&mut rows, &mut seen, &json!({})).is_err());
    }

    #[test]
    fn missing_diff_is_never_printed_as_a_patch() {
        let missing = serde_json::json!({"type":"artifact.missing","payload":{"data":{"kind":"diff","reason":"timeout"}}});
        let events = &[missing];
        let marker = Some("(diff unavailable: timeout)");
        for (body, ledger) in [
            (None, &events[..]),
            (marker, &events[..]),
            (marker, &[][..]),
        ] {
            assert!(matches!(classify_diff(body, ledger), Diff::Missing(s) if s == "timeout"));
        }
        assert!(matches!(classify_diff(None, &[]), Diff::Absent));
        for patch in ["", "diff --git a/f b/f"] {
            assert!(matches!(classify_diff(Some(patch), events), Diff::Patch(s) if s == patch));
        }
    }
}
