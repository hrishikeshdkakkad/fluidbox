//! What a run was, and what it left behind — read back from the control plane.
//!
//! Nothing here is asserted by the CLI: every number comes from the session
//! row, the usage totals, the artifact, or the event ledger. If the ledger
//! recorded zero gate decisions the summary says zero; it does not restate a
//! guarantee next to a count that contradicts it.

use crate::style;
use crate::timeline::{clip, is_terminal};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::BTreeMap;

// ─── The diff ──────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub path: String,
    /// `A`dded, `M`odified, `D`eleted or `R`enamed.
    pub kind: char,
    pub added: usize,
    pub removed: usize,
    pub binary: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiffStat {
    pub files: Vec<FileChange>,
}

impl DiffStat {
    pub fn added(&self) -> usize {
        self.files.iter().map(|f| f.added).sum()
    }
    pub fn removed(&self) -> usize {
        self.files.iter().map(|f| f.removed).sum()
    }
}

fn strip_side(path: &str, side: &str) -> String {
    // `+++ b/src/x.js` (git appends a tab + timestamp only for non-git diffs).
    let path = path.split('\t').next().unwrap_or(path).trim();
    let path = path.trim_matches('"');
    path.strip_prefix(side).unwrap_or(path).to_string()
}

/// Per-file change counts from a unified git diff. Counts only lines inside
/// hunks, so a removed line that happens to read `--- x` is a removal and not
/// a file header.
pub fn diffstat(patch: &str) -> DiffStat {
    let mut files: Vec<FileChange> = Vec::new();
    let mut in_hunk = false;
    for line in patch.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            // Provisional path; the `+++`/`---`/`rename to` lines refine it.
            let path = rest
                .rsplit_once(" b/")
                .map(|(_, b)| b.trim_matches('"').to_string())
                .unwrap_or_else(|| rest.to_string());
            files.push(FileChange {
                path,
                kind: 'M',
                added: 0,
                removed: 0,
                binary: false,
            });
            in_hunk = false;
            continue;
        }
        let Some(cur) = files.last_mut() else {
            continue;
        };
        if line.starts_with("@@") {
            in_hunk = true;
            continue;
        }
        if in_hunk {
            if line.starts_with('+') {
                cur.added += 1;
            } else if line.starts_with('-') {
                cur.removed += 1;
            }
            continue;
        }
        if line.starts_with("new file mode") {
            cur.kind = 'A';
        } else if line.starts_with("deleted file mode") {
            cur.kind = 'D';
        } else if let Some(to) = line.strip_prefix("rename to ") {
            cur.kind = 'R';
            cur.path = to.trim_matches('"').to_string();
        } else if let Some(p) = line.strip_prefix("+++ ") {
            if p.trim() != "/dev/null" {
                cur.path = strip_side(p, "b/");
            }
        } else if let Some(p) = line.strip_prefix("--- ") {
            if cur.kind == 'D' && p.trim() != "/dev/null" {
                cur.path = strip_side(p, "a/");
            }
        } else if line.starts_with("Binary files ") || line.starts_with("GIT binary patch") {
            cur.binary = true;
        }
    }
    DiffStat { files }
}

// ─── The gate ──────────────────────────────────────────────────────────────

/// Every `tool.decision` in the ledger, grouped by (verdict, source).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct GateTally {
    pub by: BTreeMap<(String, String), usize>,
    pub approvals_requested: usize,
}

impl GateTally {
    pub fn total(&self) -> usize {
        self.by.values().sum()
    }
}

fn event_type(ev: &Value) -> &str {
    ev.get("type")
        .and_then(|t| t.as_str())
        .or_else(|| ev.pointer("/payload/type").and_then(|t| t.as_str()))
        .unwrap_or("")
}

pub fn gate_tally(events: &[Value]) -> GateTally {
    let mut tally = GateTally::default();
    for ev in events {
        match event_type(ev) {
            "tool.decision" => {
                let d = ev.pointer("/payload/data").unwrap_or(&Value::Null);
                let verdict = d.get("verdict").and_then(|v| v.as_str()).unwrap_or("?");
                let source = d.get("source").and_then(|v| v.as_str()).unwrap_or("?");
                *tally
                    .by
                    .entry((verdict.to_string(), source.to_string()))
                    .or_insert(0) += 1;
            }
            "approval.requested" => tally.approvals_requested += 1,
            _ => {}
        }
    }
    tally
}

fn tally_phrase(verdict: &str, source: &str) -> String {
    match (verdict, source) {
        ("allow", "policy") => "allowed by policy".into(),
        ("allow", "human") => "allowed after a human approved".into(),
        ("allow", "session_scope") => "allowed by an earlier approve-for-this-run".into(),
        ("deny", "policy") => "denied by policy".into(),
        ("deny", "human") => "denied by a human".into(),
        ("deny", "timeout") => "denied — the approval timed out".into(),
        ("deny", "autonomy_rewrite") => {
            "denied — needed approval, and the run was autonomous".into()
        }
        ("deny", "trust_tier") => "denied by the read-only trust tier".into(),
        ("deny", "budget") => "denied — the budget was spent".into(),
        (v, s) => format!("{v} ({s})"),
    }
}

// ─── Formatting ────────────────────────────────────────────────────────────

pub fn fmt_duration(secs: i64) -> String {
    let secs = secs.max(0);
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
    }
}

/// Sub-dollar amounts keep four decimals: a first run costs cents, and
/// `$0.08` would hide the difference between a $0.076 run and a $0.084 one.
pub fn fmt_cost(usd: f64) -> String {
    if usd < 1.0 {
        format!("${usd:.4}")
    } else {
        format!("${usd:.2}")
    }
}

pub fn fmt_count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn ts(v: &Value, key: &str) -> Option<DateTime<Utc>> {
    v.get(key)
        .and_then(|t| t.as_str())
        .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
        .map(|t| t.with_timezone(&Utc))
}

/// Wall-clock seconds from creation to the terminal transition, when both are
/// recorded.
pub fn elapsed_secs(session: &Value) -> Option<i64> {
    let start = ts(session, "created_at")?;
    let end = ts(session, "finished_at")?;
    Some((end - start).num_seconds())
}

fn sv<'a>(v: &'a Value, pointer: &str) -> &'a str {
    v.pointer(pointer).and_then(|x| x.as_str()).unwrap_or("")
}

/// The first line of the agent's own closing message, with markdown emphasis
/// removed — enough to recognise the run by, never the whole essay.
fn first_line(text: &str) -> String {
    text.lines()
        .map(|l| l.replace("**", "").replace("__", ""))
        .map(|l| l.trim().trim_start_matches('#').trim().to_string())
        .find(|l| !l.is_empty())
        .unwrap_or_default()
}

// ─── The header ────────────────────────────────────────────────────────────

fn budget_phrase(budgets: &Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(c) = budgets.get("max_cost_usd").and_then(|c| c.as_f64()) {
        parts.push(format!("${c:.2}"));
    }
    if let Some(t) = budgets.get("max_tool_calls").and_then(|t| t.as_u64()) {
        parts.push(format!("{} tool calls", fmt_count(t)));
    }
    if let Some(w) = budgets.get("max_wall_clock_secs").and_then(|w| w.as_i64()) {
        parts.push(fmt_duration(w));
    }
    if parts.is_empty() {
        "none set".into()
    } else {
        parts.join(" · ")
    }
}

fn workspace_phrase(session: &Value) -> String {
    let ws = session
        .pointer("/run_spec/workspace")
        .filter(|w| !w.is_null())
        .or_else(|| session.get("repo_source"))
        .unwrap_or(&Value::Null);
    match sv(ws, "/kind") {
        "local_copy" => format!(
            "a copy of {} (the original is never modified)",
            sv(ws, "/path")
        ),
        "git_repository" => {
            let mut what = sv(ws, "/clone_url").to_string();
            if what.is_empty() {
                what = sv(ws, "/repository").to_string();
            }
            let r = sv(ws, "/ref");
            if !r.is_empty() {
                what.push_str(&format!(" @ {r}"));
            }
            format!("{what} (fetched by the control plane)")
        }
        "" | "none" | "scratch" => "an empty scratch workspace (no --repo given)".into(),
        other => other.to_string(),
    }
}

/// What was frozen when the run was created. Printed right after `run` so the
/// answer to "what is this agent allowed to do?" is on screen before it acts.
pub fn render_header(session: &Value) -> Vec<String> {
    let spec = session.get("run_spec").unwrap_or(&Value::Null);
    let policy = sv(spec, "/policy_snapshot/name");
    let version = spec.get("policy_version").and_then(|v| v.as_i64());
    let mut policy_line = if policy.is_empty() {
        "(unnamed)".to_string()
    } else {
        format!("\"{policy}\"")
    };
    if let Some(v) = version {
        policy_line.push_str(&format!(" v{v}"));
    }
    policy_line.push_str(" · frozen for this run");
    let label = |l: &str| style::dim(&format!("  {l:<9}"));
    vec![
        format!("{}{}", label("task"), clip(sv(session, "/task"), 300)),
        format!("{}{}", label("repo"), workspace_phrase(session)),
        format!(
            "{}{} · {}",
            label("agent"),
            sv(spec, "/agent_name"),
            sv(spec, "/model")
        ),
        format!("{}{policy_line}", label("policy")),
        format!(
            "{}{}",
            label("budget"),
            budget_phrase(spec.get("budgets").unwrap_or(&Value::Null))
        ),
    ]
}

// ─── The summary ───────────────────────────────────────────────────────────

pub enum DiffState<'a> {
    /// The collected patch (possibly empty: the agent changed nothing).
    Patch(&'a str),
    /// The ledger recorded that the diff could not be collected.
    Missing(String),
    /// No diff artifact and no explanation (e.g. the run never started).
    Absent,
}

pub struct RunView<'a> {
    pub session: &'a Value,
    pub usage: &'a Value,
    pub events: &'a [Value],
    pub diff: DiffState<'a>,
    /// Point at `show` for the timeline. False when `show` itself is printing.
    pub suggest_show: bool,
}

fn label(l: &str) -> String {
    style::bold(&format!("  {l:<10}"))
}

const CONT: &str = "            ";

/// The whole outcome on one line, for the interactive session. Same sources as
/// [`render_summary`], which `/show` still prints.
pub fn render_outcome(view: &RunView) -> String {
    let status = sv(view.session, "/status");
    let mut parts: Vec<String> = Vec::new();
    if let Some(secs) = elapsed_secs(view.session) {
        parts.push(fmt_duration(secs));
    }
    let calls = gate_tally(view.events).total();
    if calls > 0 {
        parts.push(plural(calls, "tool call", "tool calls"));
    }
    if let Some(cost) = view.usage.get("cost_usd").and_then(|c| c.as_f64()) {
        parts.push(fmt_cost(cost));
    }
    let mut next = "";
    match &view.diff {
        DiffState::Patch(patch) => {
            let stat = diffstat(patch);
            if !stat.files.is_empty() {
                parts.push(format!(
                    "{} changed (+{} −{})",
                    plural(stat.files.len(), "file", "files"),
                    stat.added(),
                    stat.removed()
                ));
                next = "   /diff  /apply";
            }
        }
        DiffState::Missing(_) => parts.push("the diff was not collected".into()),
        DiffState::Absent => {}
    }
    let detail = style::dim(&format!("{}{next}", parts.join(" · ")));
    if status == "completed" {
        return format!("  {} {detail}", style::green("✔"));
    }
    let reason = sv(view.session, "/status_reason");
    let why = if reason.is_empty() {
        String::new()
    } else {
        format!(" — {}", clip(reason, 300))
    };
    format!(
        "  {} {}{why} {detail}",
        style::red("✖"),
        style::bold(status)
    )
}

pub fn render_summary(view: &RunView, cli: &str) -> Vec<String> {
    let session = view.session;
    let id = sv(session, "/id");
    let status = sv(session, "/status");
    let mut out = vec![String::new()];

    // Outcome.
    let took = elapsed_secs(session)
        .map(|s| format!(" in {}", fmt_duration(s)))
        .unwrap_or_default();
    if status == "completed" {
        out.push(format!(
            "  {} {}{took}",
            style::green("✔"),
            style::bold("completed")
        ));
    } else if is_terminal(status) {
        let mut line = format!("  {} {}{took}", style::red("✖"), style::bold(status));
        let reason = sv(session, "/status_reason");
        if !reason.is_empty() {
            line.push_str(&format!(" — {}", clip(reason, 300)));
        }
        out.push(line);
    } else {
        out.push(format!(
            "  {} still {} — this is a snapshot, not a final result",
            style::yellow("…"),
            style::bold(status)
        ));
    }
    out.push(String::new());

    // What changed.
    let mut applicable = false;
    match &view.diff {
        DiffState::Patch(patch) => {
            let stat = diffstat(patch);
            if stat.files.is_empty() {
                out.push(format!("{}no files changed", label("Changed")));
            } else {
                applicable = true;
                out.push(format!(
                    "{}{} · +{} −{}",
                    label("Changed"),
                    plural(stat.files.len(), "file", "files"),
                    stat.added(),
                    stat.removed()
                ));
                for f in stat.files.iter().take(12) {
                    let counts = if f.binary {
                        "binary".to_string()
                    } else {
                        format!("+{} −{}", f.added, f.removed)
                    };
                    out.push(format!(
                        "{CONT}{} {}  {}",
                        f.kind,
                        f.path,
                        style::dim(&counts)
                    ));
                }
                if stat.files.len() > 12 {
                    out.push(format!("{CONT}… and {} more", stat.files.len() - 12));
                }
            }
        }
        DiffState::Missing(reason) => out.push(format!(
            "{}{}",
            label("Changed"),
            style::yellow(&format!(
                "the diff was not collected: {}",
                clip(reason, 200)
            ))
        )),
        DiffState::Absent => out.push(format!(
            "{}no diff was collected for this run",
            label("Changed")
        )),
    }

    // What it was allowed to do.
    let tally = gate_tally(view.events);
    let spec = session.get("run_spec").unwrap_or(&Value::Null);
    if tally.total() == 0 {
        out.push(format!(
            "{}no tool call reached the gate in this run",
            label("Allowed")
        ));
    } else {
        out.push(format!(
            "{}{} — each decided by the control plane before it ran",
            label("Allowed"),
            plural(tally.total(), "tool call", "tool calls")
        ));
        for ((verdict, source), n) in &tally.by {
            out.push(format!("{CONT}{n} {}", tally_phrase(verdict, source)));
        }
    }
    let policy = sv(spec, "/policy_snapshot/name");
    if !policy.is_empty() {
        let version = spec
            .get("policy_version")
            .and_then(|v| v.as_i64())
            .map(|v| format!(" v{v}"))
            .unwrap_or_default();
        out.push(style::dim(&format!(
            "{CONT}policy \"{policy}\"{version}, {} — frozen when the run was created",
            sv(session, "/autonomy")
        )));
    }

    // What it cost.
    let cost = view
        .usage
        .get("cost_usd")
        .and_then(|c| c.as_f64())
        .unwrap_or(0.0);
    let requests = view
        .usage
        .get("requests")
        .and_then(|r| r.as_u64())
        .unwrap_or(0);
    if requests == 0 {
        out.push(format!("{}no model requests were metered", label("Cost")));
    } else {
        let mut line = format!(
            "{}{} · {} · {}",
            label("Cost"),
            fmt_cost(cost),
            plural(requests as usize, "model request", "model requests"),
            sv(spec, "/model")
        );
        if let Some(max) = spec
            .pointer("/budgets/max_cost_usd")
            .and_then(|m| m.as_f64())
        {
            line.push_str(&style::dim(&format!("  (budget ${max:.2})")));
        }
        out.push(line);
    }

    // The agent's own account.
    let said = first_line(sv(session, "/result_summary"));
    if !said.is_empty() {
        // Quoted: these are the agent's words about its own work, not a
        // finding of the control plane.
        out.push(format!("{}“{}”", label("Agent"), clip(&said, 110)));
    }

    // How to look closer.
    out.push(String::new());
    if view.suggest_show {
        out.push(format!("{}{cli} show {id}", label("Inspect")));
        out.push(style::dim(&format!(
            "{CONT}the timeline, every gate decision, and the frozen run spec"
        )));
    }
    if applicable {
        out.push(format!("{}{cli} diff {id}", label("Diff")));
        let ws = spec.get("workspace").unwrap_or(&Value::Null);
        if status == "completed" && sv(ws, "/kind") == "local_copy" && !sv(ws, "/path").is_empty() {
            out.push(format!("{}{cli} apply {id}", label("Apply")));
            out.push(style::dim(&format!(
                "{CONT}writes the change into {} — untouched until you run this",
                sv(ws, "/path")
            )));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ID: &str = "01a258d6-0766-7a60-ad09-9db052db4adb";

    const PATCH: &str = "diff --git a/src/cart.js b/src/cart.js\n\
index ba0a0b6..81ff843 100644\n\
--- a/src/cart.js\n\
+++ b/src/cart.js\n\
@@ -1,5 +1,5 @@\n\
 function cartTotal(items) {\n\
-  return items.reduce((sum, item) => sum + item.price, 0);\n\
+  return items.reduce((sum, item) => sum + item.price * item.quantity, 0);\n\
 }\n\
 module.exports = { cartTotal };\n";

    fn decision(verdict: &str, source: &str) -> Value {
        json!({ "type": "tool.decision",
                "payload": { "type": "tool.decision",
                             "data": { "verdict": verdict, "source": source } } })
    }

    fn session(status: &str) -> Value {
        json!({
            "id": ID,
            "status": status,
            "status_reason": null,
            "autonomy": "supervised",
            "task": "Fix the failing test",
            "result_summary": "**Fixed.** `cartTotal` ignored quantity.\n\nDetails follow.",
            "created_at": "2026-12-09T03:25:51.339238Z",
            "finished_at": "2026-12-09T03:26:07.896773Z",
            "run_spec": {
                "agent_name": "claude-fixer",
                "model": "claude-haiku-4-5",
                "policy_snapshot": { "name": "default" },
                "policy_version": 1,
                "budgets": { "max_cost_usd": 2.5, "max_tool_calls": 100, "max_wall_clock_secs": 1800 },
                "workspace": { "kind": "local_copy", "path": "/home/dev/my repo" }
            }
        })
    }

    fn usage() -> Value {
        json!({ "cost_usd": 0.0797382, "requests": 10, "input_tokens": 579, "output_tokens": 1159 })
    }

    fn render(session: &Value, events: &[Value], diff: DiffState) -> String {
        style::set_enabled(false);
        let usage = usage();
        render_summary(
            &RunView {
                session,
                usage: &usage,
                events,
                diff,
                suggest_show: true,
            },
            "./fluidbox",
        )
        .join("\n")
    }

    #[test]
    fn diffstat_counts_hunk_lines_per_file() {
        let stat = diffstat(PATCH);
        assert_eq!(
            stat.files,
            vec![FileChange {
                path: "src/cart.js".into(),
                kind: 'M',
                added: 1,
                removed: 1,
                binary: false
            }]
        );
        assert_eq!((stat.added(), stat.removed()), (1, 1));
    }

    #[test]
    fn diffstat_handles_added_deleted_renamed_and_binary_files() {
        let patch = "diff --git a/deploy.log b/deploy.log\n\
new file mode 100644\n\
index 0000000..943e030\n\
--- /dev/null\n\
+++ b/deploy.log\n\
@@ -0,0 +1,2 @@\n\
+one\n\
+two\n\
diff --git a/old.txt b/old.txt\n\
deleted file mode 100644\n\
index 943e030..0000000\n\
--- a/old.txt\n\
+++ /dev/null\n\
@@ -1 +0,0 @@\n\
-gone\n\
diff --git a/a.txt b/b.txt\n\
similarity index 100%\n\
rename from a.txt\n\
rename to b.txt\n\
diff --git a/logo.png b/logo.png\n\
index 1111111..2222222 100644\n\
Binary files a/logo.png and b/logo.png differ\n";
        let stat = diffstat(patch);
        let got: Vec<(char, &str, usize, usize, bool)> = stat
            .files
            .iter()
            .map(|f| (f.kind, f.path.as_str(), f.added, f.removed, f.binary))
            .collect();
        assert_eq!(
            got,
            vec![
                ('A', "deploy.log", 2, 0, false),
                ('D', "old.txt", 0, 1, false),
                ('R', "b.txt", 0, 0, false),
                ('M', "logo.png", 0, 0, true),
            ]
        );
    }

    #[test]
    fn a_removed_line_that_looks_like_a_file_header_is_still_a_removal() {
        // Inside a hunk `--- x` is the removal of the line `-- x`.
        let patch = "diff --git a/notes.md b/notes.md\n\
--- a/notes.md\n\
+++ b/notes.md\n\
@@ -1,2 +1,2 @@\n\
--- old rule\n\
+++ new rule\n";
        let stat = diffstat(patch);
        assert_eq!(stat.files.len(), 1);
        assert_eq!(stat.files[0].path, "notes.md");
        assert_eq!((stat.files[0].added, stat.files[0].removed), (1, 1));
    }

    #[test]
    fn an_empty_patch_is_no_files() {
        assert!(diffstat("").files.is_empty());
        assert!(diffstat("\n").files.is_empty());
    }

    #[test]
    fn the_gate_tally_groups_by_verdict_and_source() {
        let events = vec![
            decision("allow", "policy"),
            decision("allow", "policy"),
            decision("allow", "human"),
            decision("deny", "policy"),
            json!({ "type": "approval.requested", "payload": { "data": {} } }),
            json!({ "type": "agent.message", "payload": { "data": {} } }),
        ];
        let tally = gate_tally(&events);
        assert_eq!(tally.total(), 4);
        assert_eq!(tally.approvals_requested, 1);
        assert_eq!(tally.by[&("allow".into(), "policy".into())], 2);
        assert_eq!(tally.by[&("allow".into(), "human".into())], 1);
        assert_eq!(tally.by[&("deny".into(), "policy".into())], 1);
    }

    #[test]
    fn a_completed_run_answers_changed_allowed_cost_and_inspect() {
        let events = vec![decision("allow", "policy"); 9];
        let text = render(&session("completed"), &events, DiffState::Patch(PATCH));
        assert!(text.contains("✔ completed in 16s"), "{text}");
        assert!(text.contains("Changed   1 file · +1 −1"), "{text}");
        assert!(text.contains("M src/cart.js  +1 −1"), "{text}");
        assert!(
            text.contains(
                "Allowed   9 tool calls — each decided by the control plane before it ran"
            ),
            "{text}"
        );
        assert!(text.contains("9 allowed by policy"), "{text}");
        assert!(text.contains("policy \"default\" v1, supervised"), "{text}");
        assert!(
            text.contains(
                "Cost      $0.0797 · 10 model requests · claude-haiku-4-5  (budget $2.50)"
            ),
            "{text}"
        );
        assert!(
            text.contains("Agent     “Fixed. `cartTotal` ignored quantity.”"),
            "{text}"
        );
        assert!(
            text.contains(&format!("Inspect   ./fluidbox show {ID}")),
            "{text}"
        );
        assert!(
            text.contains(&format!("Diff      ./fluidbox diff {ID}")),
            "{text}"
        );
        assert!(
            text.contains(&format!("Apply     ./fluidbox apply {ID}")),
            "{text}"
        );
        assert!(
            text.contains(
                "writes the change into /home/dev/my repo — untouched until you run this"
            ),
            "{text}"
        );
    }

    #[test]
    fn zero_gate_decisions_is_reported_as_zero_not_as_a_guarantee() {
        let text = render(&session("completed"), &[], DiffState::Patch(""));
        assert!(
            text.contains("no tool call reached the gate in this run"),
            "{text}"
        );
        assert!(
            !text.contains("each decided by the control plane"),
            "{text}"
        );
        assert!(text.contains("no files changed"), "{text}");
        assert!(!text.contains("Apply"), "nothing to apply: {text}");
    }

    #[test]
    fn a_failed_run_leads_with_the_reason_and_offers_no_apply() {
        let mut s = session("failed");
        s["status_reason"] =
            json!("provider error: create_network: cannot reach the Docker daemon");
        s["result_summary"] = Value::Null;
        let text = render(&s, &[], DiffState::Absent);
        assert!(
            text.contains(
                "✖ failed in 16s — provider error: create_network: cannot reach the Docker daemon"
            ),
            "{text}"
        );
        assert!(
            text.contains("no diff was collected for this run"),
            "{text}"
        );
        assert!(!text.contains("Apply"), "{text}");
        assert!(text.contains(&format!("./fluidbox show {ID}")), "{text}");
    }

    #[test]
    fn an_uncollected_diff_is_named_never_shown_as_no_changes() {
        let text = render(
            &session("completed"),
            &[],
            DiffState::Missing("the workspace baseline is gone".into()),
        );
        assert!(
            text.contains("the diff was not collected: the workspace baseline is gone"),
            "{text}"
        );
        assert!(!text.contains("no files changed"), "{text}");
    }

    #[test]
    fn show_does_not_tell_you_to_run_show() {
        style::set_enabled(false);
        let (session, usage) = (session("completed"), usage());
        let text = render_summary(
            &RunView {
                session: &session,
                usage: &usage,
                events: &[],
                diff: DiffState::Patch(PATCH),
                suggest_show: false,
            },
            "./fluidbox",
        )
        .join("\n");
        assert!(!text.contains("Inspect"), "{text}");
        assert!(
            text.contains(&format!("Diff      ./fluidbox diff {ID}")),
            "{text}"
        );
        assert!(
            text.contains(&format!("Apply     ./fluidbox apply {ID}")),
            "{text}"
        );
    }

    #[test]
    fn a_run_that_is_still_going_is_labelled_a_snapshot() {
        let mut s = session("running");
        s["finished_at"] = Value::Null;
        let text = render(&s, &[], DiffState::Absent);
        assert!(
            text.contains("still running — this is a snapshot"),
            "{text}"
        );
    }

    #[test]
    fn the_header_states_what_was_frozen() {
        style::set_enabled(false);
        let lines = render_header(&session("provisioning")).join("\n");
        assert!(lines.contains("task     Fix the failing test"), "{lines}");
        assert!(
            lines.contains("repo     a copy of /home/dev/my repo (the original is never modified)"),
            "{lines}"
        );
        assert!(
            lines.contains("agent    claude-fixer · claude-haiku-4-5"),
            "{lines}"
        );
        assert!(
            lines.contains("policy   \"default\" v1 · frozen for this run"),
            "{lines}"
        );
        assert!(
            lines.contains("budget   $2.50 · 100 tool calls · 30m 00s"),
            "{lines}"
        );
    }

    #[test]
    fn a_run_without_a_repo_says_it_started_empty() {
        style::set_enabled(false);
        let mut s = session("provisioning");
        s["run_spec"]["workspace"] = json!({ "kind": "none" });
        let lines = render_header(&s).join("\n");
        assert!(
            lines.contains("an empty scratch workspace (no --repo given)"),
            "{lines}"
        );
    }

    #[test]
    fn formatting_helpers() {
        assert_eq!(fmt_duration(0), "0s");
        assert_eq!(fmt_duration(59), "59s");
        assert_eq!(fmt_duration(125), "2m 05s");
        assert_eq!(fmt_duration(3725), "1h 02m");
        assert_eq!(fmt_cost(0.0797382), "$0.0797");
        assert_eq!(fmt_cost(2.5), "$2.50");
        assert_eq!(fmt_count(999), "999");
        assert_eq!(fmt_count(1000), "1,000");
        assert_eq!(fmt_count(1234567), "1,234,567");
    }
}
