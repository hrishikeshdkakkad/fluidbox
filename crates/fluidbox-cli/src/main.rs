//! `fluidbox` — the CLI client for the control plane.
//!
//! A thin client over the public `/v1` API: it creates runs, follows their
//! event stream, and reads results back. It holds no logic of its own — every
//! verdict, number and artifact it prints was produced by the control plane.

mod apply;
mod bind;
mod client;
mod endpoint;
mod follow;
mod style;
mod summary;
mod timeline;

use anyhow::{anyhow, Context, Result};
use clap::{Parser, Subcommand};
use client::Client;
use serde_json::{json, Value};
use std::io::IsTerminal;
use std::process::ExitCode;
use summary::{DiffState, RunView};

/// Exit status of `run`/`watch` when the run ended anywhere but `completed`,
/// so a script can tell "the agent failed" (2) from "the CLI failed" (1).
const EXIT_RUN_NOT_COMPLETED: u8 = 2;

#[derive(Parser)]
#[command(
    name = "fluidbox",
    about = "Run governed AI coding agents in disposable sandboxes",
    after_help = "Examples:\n  \
        fluidbox run --repo . --task \"Fix the failing test\"\n  \
        fluidbox show                 the latest run: timeline, gate decisions, cost\n  \
        fluidbox apply                write the latest run's change into your repo\n\n\
        Exit status of run/watch: 0 = completed, 2 = the run ended failed, cancelled or\n\
        over budget, 1 = the CLI could not do what was asked."
)]
struct Cli {
    /// Control plane URL
    #[arg(
        long,
        env = "FLUIDBOX_API_URL",
        default_value = "http://127.0.0.1:8787",
        global = true
    )]
    url: String,
    /// Admin token (or a personal access token)
    // `hide_env_values`: without it `--help` prints the live credential.
    #[arg(
        long,
        env = "FLUIDBOX_ADMIN_TOKEN",
        hide_env_values = true,
        global = true
    )]
    token: Option<String>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Start a run of an agent, follow it, and summarize the result.
    Run {
        #[arg(long, default_value = "claude-fixer")]
        agent: String,
        /// What the agent should do this time.
        #[arg(long)]
        task: String,
        /// Local repo path to work in (copied; original untouched).
        #[arg(long, conflicts_with_all = ["git_url", "repository"])]
        repo: Option<String>,
        /// Remote repository to clone (fetched control-plane-side; the
        /// sandbox never holds a git credential).
        #[arg(long)]
        git_url: Option<String>,
        /// GitHub repository as owner/name (with --connection or public).
        #[arg(long)]
        repository: Option<String>,
        /// Branch/tag to check out (default: remote HEAD).
        #[arg(long)]
        git_ref: Option<String>,
        /// Exact commit to check out (wins over --git-ref).
        #[arg(long)]
        git_commit: Option<String>,
        /// Integration connection id supplying the fetch credential.
        #[arg(long)]
        connection: Option<String>,
        /// Run with no repository at all (an empty scratch workspace), even if
        /// the agent declares a default one.
        #[arg(long, conflicts_with_all = ["repo", "git_url", "repository"])]
        no_repo: bool,
        /// Pin a requirement slot to a connection (id or exact name) for this
        /// run, e.g. --bind device=dev-machine-01
        #[arg(long = "bind", value_name = "SLOT=CONNECTION")]
        bind: Vec<String>,
        /// Run without a human in the loop (approvals take the policy fallback).
        #[arg(long)]
        autonomous: bool,
        /// Print the session id and return; don't follow the run.
        #[arg(long)]
        detach: bool,
        /// Also show model requests and bookkeeping events.
        #[arg(long, short)]
        verbose: bool,
    },
    /// List integration connections.
    Connections,
    /// List recent runs.
    Sessions,
    /// Print one run as raw JSON (status, frozen spec, usage).
    Get { id: String },
    /// Follow a run's live timeline (the latest run if no id is given).
    Watch {
        id: Option<String>,
        #[arg(long, short)]
        verbose: bool,
    },
    /// Show a run: what was frozen, the timeline, every gate decision, the cost
    /// (the latest run if no id is given).
    Show {
        id: Option<String>,
        #[arg(long, short)]
        verbose: bool,
    },
    /// Print a run's diff as a patch (the latest run if no id is given).
    Diff { id: Option<String> },
    /// Write a run's diff into a local directory (the latest run if no id is
    /// given). A run never modifies the repo it was pointed at; this does.
    Apply {
        id: Option<String>,
        /// Directory to apply into. Defaults to the local repo the run copied.
        #[arg(long)]
        to: Option<String>,
        /// Only report whether the patch would apply; change nothing.
        #[arg(long)]
        check: bool,
    },
    /// List pending approvals.
    Approvals,
    /// Approve a pending approval.
    Approve {
        id: String,
        /// Approve for the whole session (this tool/pattern).
        #[arg(long)]
        session: bool,
    },
    /// Deny a pending approval.
    Deny { id: String },
    /// List agents.
    Agents,
    /// Enroll this computer as a governed device, and run its endpoint client.
    Endpoint {
        #[command(subcommand)]
        cmd: endpoint::EndpointCmd,
    },
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(|x| x.as_str()).unwrap_or("")
}

/// A full session id from what the user typed: nothing (the latest run), a
/// full UUID, or an unambiguous prefix of a recent one.
async fn resolve_id(client: &Client, given: Option<&str>) -> Result<String> {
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

/// Read the run back and print its summary. Returns the status it found.
async fn print_summary(client: &Client, id: &str, suggest_show: bool) -> Result<String> {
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
    for line in summary::render_summary(&view, &client.cli) {
        println!("{line}");
    }
    Ok(res
        .pointer("/session/status")
        .and_then(|s| s.as_str())
        .unwrap_or("")
        .to_string())
}

fn exit_for(status: &str) -> u8 {
    if status == "completed" {
        0
    } else {
        EXIT_RUN_NOT_COMPLETED
    }
}

fn follow_opts(verbose: bool) -> follow::FollowOpts {
    follow::FollowOpts {
        verbose,
        // Prompt only when a person is really there, and never when asked not to.
        interactive: std::io::stdin().is_terminal()
            && std::io::stdout().is_terminal()
            && std::env::var_os("FLUIDBOX_NO_PROMPT").is_none(),
    }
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

fn no_admin_token() -> anyhow::Error {
    anyhow!(
        "no admin token. The control plane's token is FLUIDBOX_ADMIN_TOKEN in the .env of \
         your fluidbox checkout.\n  Run the CLI through the checkout's launcher, which loads \
         it for you:  ./fluidbox …\n  or pass it yourself:  --token <token>  /  \
         export FLUIDBOX_ADMIN_TOKEN=<token>"
    )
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

async fn run(cli: Cli) -> Result<u8> {
    let invoked_as = std::env::var("FLUIDBOX_CLI_NAME")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let launcher = invoked_as.is_some();
    let name = invoked_as.unwrap_or_else(|| "fluidbox".to_string());
    // The endpoint client has its own credential (the device identity file);
    // only `endpoint enroll` needs the admin token, and asks for it itself.
    if let Cmd::Endpoint { cmd } = &cli.cmd {
        return endpoint::dispatch(cmd.clone(), cli.url, cli.token, name, launcher).await;
    }
    let token = cli
        .token
        .filter(|t| !t.trim().is_empty())
        .ok_or_else(no_admin_token)?;
    let client = Client::new(cli.url, token, name, launcher);

    match cli.cmd {
        Cmd::Run {
            agent,
            task,
            repo,
            git_url,
            repository,
            git_ref,
            git_commit,
            connection,
            no_repo,
            bind,
            autonomous,
            detach,
            verbose,
        } => {
            let is_git = git_url.is_some() || repository.is_some();
            if !is_git && (git_ref.is_some() || git_commit.is_some() || connection.is_some()) {
                return Err(anyhow!(
                    "--git-ref/--git-commit/--connection need --git-url or --repository"
                ));
            }
            let workspace = if no_repo {
                Some(json!({ "kind": "scratch" }))
            } else if is_git {
                let mut ws = json!({ "kind": "git_repository" });
                if let Some(u) = git_url {
                    ws["clone_url"] = json!(u);
                }
                if let Some(r) = repository {
                    ws["repository"] = json!(r);
                }
                if let Some(r) = git_ref {
                    ws["ref"] = json!(r);
                }
                if let Some(c) = git_commit {
                    ws["commit_sha"] = json!(c);
                }
                if let Some(c) = connection {
                    ws["connection_id"] = json!(c);
                }
                Some(ws)
            } else {
                match repo {
                    Some(p) => {
                        let abs = std::fs::canonicalize(&p)
                            .with_context(|| format!("repo path {p} not found"))?;
                        Some(json!({ "kind": "local_copy", "path": abs.to_string_lossy() }))
                    }
                    // Omitted → the server resolves the agent's default
                    // workspace (or scratch).
                    None => None,
                }
            };
            let mut body = json!({ "agent": agent, "task": task, "autonomous": autonomous });
            if let Some(ws) = workspace {
                body["workspace"] = ws;
            }
            if let Some(bindings) = bind::resolve_bindings(&client, &bind).await? {
                body["bindings"] = bindings;
            }
            let res = client.post("/v1/sessions", body).await?;
            let id = res["session"]["id"]
                .as_str()
                .ok_or_else(|| anyhow!("no session id"))?
                .to_string();
            // This line's shape is parsed by scripts (`session <uuid>`): keep it.
            println!(
                "▶ session {id}  (agent={agent}, autonomy={})",
                if autonomous {
                    "autonomous"
                } else {
                    "supervised"
                }
            );
            if detach {
                return Ok(0);
            }
            for line in summary::render_header(&res["session"]) {
                println!("{line}");
            }
            println!();
            follow::follow(&client, &id, &follow_opts(verbose)).await?;
            let status = print_summary(&client, &id, true).await?;
            return Ok(exit_for(&status));
        }
        Cmd::Sessions => {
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
        }
        Cmd::Get { id } => {
            let res = client.get(&format!("/v1/sessions/{id}")).await?;
            println!("{}", serde_json::to_string_pretty(&res)?);
        }
        Cmd::Watch { id, verbose } => {
            let id = resolve_id(&client, id.as_deref()).await?;
            follow::follow(&client, &id, &follow_opts(verbose)).await?;
            let status = print_summary(&client, &id, true).await?;
            return Ok(exit_for(&status));
        }
        Cmd::Show { id, verbose } => {
            let id = resolve_id(&client, id.as_deref()).await?;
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
            for ev in all_events(&client, &id).await? {
                for line in tl.render(&ev).lines {
                    println!("{line}");
                }
            }
            print_summary(&client, &id, false).await?;
        }
        Cmd::Diff { id } => {
            let id = resolve_id(&client, id.as_deref()).await?;
            let events = all_events(&client, &id).await?;
            match load_diff(&client, &id, &events).await? {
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
        }
        Cmd::Apply { id, to, check } => {
            let id = resolve_id(&client, id.as_deref()).await?;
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
            let dir =
                std::fs::canonicalize(&target).with_context(|| format!("{target} not found"))?;
            let events = all_events(&client, &id).await?;
            let patch = match load_diff(&client, &id, &events).await? {
                Diff::Patch(patch) if patch.trim().is_empty() => {
                    println!("run {id} changed no files — nothing to apply");
                    return Ok(0);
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
        }
        Cmd::Approvals => {
            let res = client.get("/v1/approvals").await?;
            let list = res["approvals"].as_array().cloned().unwrap_or_default();
            if list.is_empty() {
                println!("(no pending approvals)");
            }
            for a in list {
                println!(
                    "{}  session={}  {}  “{}”",
                    str_of(&a, "id"),
                    str_of(&a, "session_id"),
                    str_of(&a, "tool"),
                    str_of(&a, "summary")
                );
            }
        }
        Cmd::Approve { id, session } => {
            let decision = if session {
                "approved_session"
            } else {
                "approved_once"
            };
            let res = client
                .post(
                    &format!("/v1/approvals/{id}/decision"),
                    json!({ "decision": decision }),
                )
                .await?;
            println!(
                "✓ {}",
                res["approval"]["status"].as_str().unwrap_or("decided")
            );
        }
        Cmd::Deny { id } => {
            client
                .post(
                    &format!("/v1/approvals/{id}/decision"),
                    json!({ "decision": "denied" }),
                )
                .await?;
            println!("✗ denied");
        }
        Cmd::Connections => {
            let res = client.get("/v1/connections").await?;
            let list = res["connections"].as_array().cloned().unwrap_or_default();
            if list.is_empty() {
                println!("(no connections — add one in the dashboard's Connections page)");
            }
            for c in list {
                println!(
                    "{}  {:<8}  {:<8}  {}",
                    c["id"].as_str().unwrap_or(""),
                    c["provider"].as_str().unwrap_or(""),
                    c["status"].as_str().unwrap_or(""),
                    c["display_name"].as_str().unwrap_or("")
                );
            }
        }
        Cmd::Endpoint { .. } => {
            return Err(anyhow!(
                "endpoint commands are dispatched before authentication"
            ));
        }
        Cmd::Agents => {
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
            for a in agents {
                println!(
                    "{}  {}",
                    a["name"].as_str().unwrap_or(""),
                    a["description"].as_str().unwrap_or("")
                );
            }
        }
    }
    Ok(0)
}

#[tokio::main]
async fn main() -> ExitCode {
    let _ = dotenvy::dotenv();
    let cli = Cli::parse();
    match run(cli).await {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("{} {e:#}", style::red("error:"));
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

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

    #[test]
    fn the_command_tree_is_well_formed() {
        Cli::command().debug_assert();
    }

    #[test]
    fn help_never_prints_the_live_token() {
        // clap shows `[env: NAME=value]` unless told not to; for a credential
        // that is a leak into every terminal scrollback and CI log.
        let cmd = Cli::command();
        let token = cmd
            .get_arguments()
            .find(|a| a.get_id() == "token")
            .expect("--token exists");
        assert!(token.is_hide_env_values_set());
    }

    #[test]
    fn url_and_token_are_accepted_after_the_subcommand_too() {
        let cli = Cli::try_parse_from([
            "fluidbox",
            "sessions",
            "--url",
            "http://example.test:9",
            "--token",
            "t",
        ])
        .expect("global flags parse in either position");
        assert_eq!(cli.url, "http://example.test:9");
        assert_eq!(cli.token.as_deref(), Some("t"));
    }

    #[test]
    fn endpoint_run_parses_and_dispatches_without_any_token() {
        let mut cli = Cli::try_parse_from(["fluidbox", "endpoint", "run", "--once"])
            .expect("endpoint run parses with no token");
        assert!(matches!(cli.cmd, Cmd::Endpoint { .. }));
        // Whatever the environment holds, a token-less endpoint command must
        // reach its own error (here: no identity file), not the admin-token one.
        cli.token = None;
        cli.cmd = Cmd::Endpoint {
            cmd: endpoint::EndpointCmd::Status {
                config: Some("/nonexistent/fluidbox/endpoint.json".into()),
            },
        };
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let err = rt.block_on(run(cli)).unwrap_err().to_string();
        assert!(err.contains("no endpoint identity"), "{err}");
        assert!(!err.contains("no admin token"), "{err}");
    }

    #[test]
    fn only_completed_exits_zero() {
        assert_eq!(exit_for("completed"), 0);
        for status in ["failed", "cancelled", "budget_exceeded", ""] {
            assert_eq!(exit_for(status), EXIT_RUN_NOT_COMPLETED, "{status:?}");
        }
    }
}
