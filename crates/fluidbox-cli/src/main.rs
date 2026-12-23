//! `fluidbox` — the CLI client for the control plane.
//!
//! A thin client over the public `/v1` API: it creates runs, follows their
//! event stream, and reads results back. It holds no logic of its own — every
//! verdict, number and artifact it prints was produced by the control plane.

mod answers;
mod apply;
mod auth;
mod bind;
mod chat;
mod client;
mod commands;
mod endpoint;
mod follow;
mod style;
mod summary;
mod timeline;

use anyhow::{anyhow, Context, Result};
use clap::{Parser, Subcommand};
use client::Client;
use commands::{print_summary, resolve_id, str_of};
use serde_json::json;
use std::io::IsTerminal;
use std::process::ExitCode;

/// Exit status of `run`/`watch` when the run ended anywhere but `completed`,
/// so a script can tell "the agent failed" (2) from "the CLI failed" (1).
const EXIT_RUN_NOT_COMPLETED: u8 = 2;

#[derive(Parser)]
#[command(
    name = "fluidbox",
    version,
    about = "Run governed AI agents from your terminal",
    override_usage = "fluidbox [OPTIONS] [\"TASK\"]\n       fluidbox [OPTIONS] <COMMAND>",
    after_help = "Examples:\n  \
        fluidbox                      start a session and type what you want done\n  \
        fluidbox \"Check disk health\"  one task, then exit\n  \
        fluidbox login                sign in with your browser\n  \
        fluidbox run --repo . --task \"Fix the failing test\"\n  \
        fluidbox show                 the latest run: timeline, gate decisions, cost\n  \
        fluidbox apply                write the latest run's change into your repo\n\n\
        Exit status of run/watch: 0 = completed, 2 = the run ended failed, cancelled or\n\
        over budget, 1 = the CLI could not do what was asked."
)]
struct Cli {
    /// Server to use [default: the one you signed in to]
    #[arg(long, env = "FLUIDBOX_API_URL", global = true)]
    url: Option<String>,
    /// Use this token instead of your sign-in (with no --url: a local server)
    // `hide_env_values`: without it `--help` prints the live credential.
    #[arg(
        long,
        env = "FLUIDBOX_ADMIN_TOKEN",
        hide_env_values = true,
        global = true
    )]
    token: Option<String>,
    /// What the agent should do, in quotes. Leave it out to start a session.
    task: Option<String>,
    /// Agent to use for the task or session
    #[arg(short, long)]
    agent: Option<String>,
    /// Code to work on: owner/name, a URL, or a folder
    #[arg(long)]
    repo: Option<String>,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Sign in with your browser.
    Login {
        /// Your organization, to skip being asked for it.
        #[arg(long)]
        org: Option<String>,
        /// Read a token from stdin instead of opening a browser.
        #[arg(long)]
        with_token: bool,
    },
    /// Sign out on this computer.
    Logout,
    /// Show who you are signed in as.
    Whoami,
    /// Start a run of an agent, follow it, and summarize the result.
    Run {
        #[arg(long, default_value = chat::DEFAULT_AGENT)]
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

fn no_admin_token() -> anyhow::Error {
    anyhow!(
        "not signed in. Sign in with:  fluidbox login\n  \
         Running your own server from a checkout? Its launcher signs you in:  ./fluidbox …\n  \
         or pass its admin token:  --token <token>  /  export FLUIDBOX_ADMIN_TOKEN=<token>"
    )
}

/// A lone word is far likelier to be a mistyped command than a task, and a
/// task costs money.
fn check_task(task: &str) -> Result<()> {
    if task.split_whitespace().nth(1).is_none() {
        return Err(anyhow!(
            "there is no command '{}' (see: fluidbox --help). \
             To give an agent a task, write it as a sentence in quotes",
            task.trim()
        ));
    }
    Ok(())
}

/// `fluidbox` and `fluidbox "task"`.
async fn converse(
    cli: Cli,
    target: auth::Target,
    connect: impl Fn(auth::Target) -> Result<Client>,
) -> Result<u8> {
    let opts = follow_opts(false);
    if let Some(task) = &cli.task {
        check_task(task)?;
    } else if !opts.interactive {
        use clap::CommandFactory;
        Cli::command().print_help()?;
        return Ok(2);
    }
    let mut target = target;
    if target.token.is_none() {
        // Only offer the browser for a server this person already chose. The
        // address can also come from a `.env` in whatever folder this is.
        let store = auth::Store::load()?;
        let chosen = target.url == auth::CLOUD_URL || store.current.as_ref() == Some(&target.url);
        if !opts.interactive || !chosen {
            return Err(anyhow!(
                "not signed in to {url}. Sign in with:  fluidbox login --url {url}",
                url = target.url
            ));
        }
        auth::login(auth::LoginOpts {
            url: Some(target.url.clone()),
            org: None,
            with_token: false,
        })
        .await?;
        target = auth::resolve(Some(target.url), None, &auth::Store::load()?);
    }
    let url = target.url.clone();
    let client = connect(target)?;
    let setup = chat::Setup::new(&client, cli.agent, cli.repo).await?;
    let Some(task) = cli.task else {
        let again = || {
            connect(auth::resolve(
                Some(url.clone()),
                None,
                &auth::Store::load()?,
            ))
        };
        chat::session(client, setup, opts, again).await?;
        return Ok(0);
    };
    let (_, ended) = chat::run_task(&client, &setup, &task, &opts).await?;
    Ok(match ended {
        chat::Ended::At(status) => exit_for(&status),
        chat::Ended::LeftRunning => 0,
    })
}

async fn run(cli: Cli) -> Result<u8> {
    let invoked_as = std::env::var("FLUIDBOX_CLI_NAME")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let launcher = invoked_as.is_some();
    let name = invoked_as.unwrap_or_else(|| "fluidbox".to_string());
    if cli.cmd.is_some() && (cli.task.is_some() || cli.agent.is_some() || cli.repo.is_some()) {
        return Err(anyhow!(
            "a task, --agent and --repo go after the command, or without one"
        ));
    }
    match &cli.cmd {
        Some(Cmd::Login { org, with_token }) => {
            auth::login(auth::LoginOpts {
                url: cli.url,
                org: org.clone(),
                with_token: *with_token,
            })
            .await?;
            return Ok(0);
        }
        Some(Cmd::Logout) => {
            auth::logout(cli.url)?;
            return Ok(0);
        }
        _ => {}
    }
    // The endpoint client has its own credential (the device identity file);
    // only `endpoint enroll` needs a sign-in, and asks for it itself. With an
    // explicit token an unreadable credentials file is nobody's problem.
    let store = if cli.token.is_some() || matches!(cli.cmd, Some(Cmd::Endpoint { .. })) {
        auth::Store::load().unwrap_or_default()
    } else {
        auth::Store::load()?
    };
    let target = auth::resolve(cli.url.clone(), cli.token.clone(), &store);
    let connect = |t: auth::Target| {
        let token = t.token.ok_or_else(no_admin_token)?;
        Ok(Client::new(t.url, token, name.clone(), launcher))
    };
    let cmd = match cli.cmd {
        Some(Cmd::Endpoint { cmd }) => {
            return endpoint::dispatch(cmd, target.url, target.token, name, launcher).await;
        }
        Some(Cmd::Whoami) => {
            auth::status(&target, &store);
            return Ok(0);
        }
        None => return converse(cli, target, connect).await,
        Some(cmd) => cmd,
    };
    let client = connect(target)?;

    match cmd {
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
        Cmd::Sessions => commands::list_runs(&client).await?,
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
        Cmd::Show { id, verbose } => commands::show(&client, id.as_deref(), verbose).await?,
        Cmd::Diff { id } => commands::diff(&client, id.as_deref()).await?,
        Cmd::Apply { id, to, check } => commands::apply(&client, id.as_deref(), to, check).await?,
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
        Cmd::Login { .. } | Cmd::Logout | Cmd::Whoami | Cmd::Endpoint { .. } => {
            return Err(anyhow!("this command is handled before signing in"));
        }
        Cmd::Agents => {
            for a in commands::list_agents(&client).await? {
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
    fn a_bare_argument_is_a_task_and_a_bare_word_is_not() {
        let cli = Cli::try_parse_from(["fluidbox", "check disk health", "--agent", "ops"]).unwrap();
        assert!(cli.cmd.is_none());
        assert_eq!(cli.agent.as_deref(), Some("ops"));
        assert!(check_task(cli.task.as_deref().unwrap()).is_ok());
        // `sessions`, mistyped: refused, never billed.
        let cli = Cli::try_parse_from(["fluidbox", "sesions"]).unwrap();
        assert!(check_task(cli.task.as_deref().unwrap()).is_err());
        assert!(matches!(
            Cli::try_parse_from(["fluidbox", "sessions"]).unwrap().cmd,
            Some(Cmd::Sessions)
        ));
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
        assert_eq!(cli.url.as_deref(), Some("http://example.test:9"));
        assert_eq!(cli.token.as_deref(), Some("t"));
    }

    #[test]
    fn endpoint_run_parses_and_dispatches_without_any_token() {
        let mut cli = Cli::try_parse_from(["fluidbox", "endpoint", "run", "--once"])
            .expect("endpoint run parses with no token");
        assert!(matches!(cli.cmd, Some(Cmd::Endpoint { .. })));
        // Whatever the environment holds, a token-less endpoint command must
        // reach its own error (here: no identity file), not the admin-token one.
        cli.token = None;
        cli.cmd = Some(Cmd::Endpoint {
            cmd: endpoint::EndpointCmd::Status {
                config: Some("/nonexistent/fluidbox/endpoint.json".into()),
            },
        });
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
