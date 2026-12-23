//! `fluidbox` with nothing after it: a prompt you type tasks into.
//!
//! Each message starts its own governed run. The control plane has no notion
//! of a follow-up yet, so the session says so rather than implying the agent
//! remembers the last message. Everything else here (which agent, which
//! repository, which computer) is only what the next run will be created with.

use crate::answers::Answers;
use crate::client::Client;
use crate::commands::{self, str_of};
use crate::follow::{self, FollowOpts, Follower};
use crate::{auth, bind, style, timeline};
use anyhow::{anyhow, bail, Context, Result};
use fluidbox_core::device::DEVICE_CONNECTOR_URL;
use rustyline::completion::Completer;
use rustyline::config::CompletionType;
use rustyline::error::ReadlineError;
use rustyline::highlight::Highlighter;
use rustyline::hint::Hinter;
use rustyline::history::FileHistory;
use rustyline::validate::Validator;
use rustyline::{Editor, Helper};
use serde_json::{json, Map, Value};
use std::borrow::Cow;
use std::path::{Path, PathBuf};

/// Seeded on every install, and what `fluidbox run` uses too.
pub const DEFAULT_AGENT: &str = "claude-fixer";

// ─── Slash commands ────────────────────────────────────────────────────────

const COMMANDS: &[(&str, &str, &str)] = &[
    ("/agent", "[name]", "choose who does the work"),
    (
        "/device",
        "[name|off]",
        "choose which enrolled computer to work on",
    ),
    (
        "/repo",
        "[owner/name|url|folder|off]",
        "choose which code to work on",
    ),
    ("/auto", "[on|off]", "run without asking for approvals"),
    ("/runs", "", "recent runs"),
    ("/show", "[run]", "everything that happened in a run"),
    ("/watch", "[run]", "follow a run that is still going"),
    ("/stop", "[run]", "stop a run"),
    ("/diff", "[run]", "what a run changed"),
    ("/apply", "[folder]", "write the last change into a folder"),
    ("/login", "", "sign in again"),
    ("/logout", "", "sign out on this computer"),
    ("/help", "", "this list"),
    ("/exit", "", "leave (runs keep going)"),
];

#[derive(Debug, PartialEq, Eq)]
enum Input<'a> {
    Nothing,
    Task(&'a str),
    Command(&'static str, Option<&'a str>),
    Unknown(&'a str),
}

/// A line starting with `/` is a command, never a task: a mistyped command
/// must not start a run. `/stat` works when only one command starts that way.
fn parse(line: &str) -> Input<'_> {
    let line = line.trim();
    if line.is_empty() {
        return Input::Nothing;
    }
    if !line.starts_with('/') {
        return Input::Task(line);
    }
    let (word, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let arg = Some(rest.trim()).filter(|a| !a.is_empty());
    if word == "/quit" {
        return Input::Command("/exit", arg);
    }
    if let Some((name, ..)) = COMMANDS.iter().find(|(n, ..)| *n == word) {
        return Input::Command(name, arg);
    }
    let mut hits = COMMANDS.iter().filter(|(n, ..)| n.starts_with(word));
    match (word.len() > 1, hits.next(), hits.next()) {
        (true, Some((name, ..)), None) => Input::Command(name, arg),
        _ => Input::Unknown(word),
    }
}

fn print_help() {
    println!("  Type what you want done. Each message starts a fresh run.\n");
    for (name, args, what) in COMMANDS {
        let left = format!("{name} {args}");
        println!("  {}  {}", style::bold(&format!("{left:<34}")), what);
    }
    println!(
        "\n  {}",
        style::dim("Ctrl-C while a run is going: stop it, or leave it running")
    );
}

// ─── What the next run works on ────────────────────────────────────────────

#[derive(Debug, PartialEq, Eq)]
enum RepoArg {
    Folder(PathBuf),
    GitHub(String),
    Url(String),
}

fn is_slug(s: &str) -> bool {
    let part = |p: &str| {
        !p.is_empty()
            && !p.starts_with('.')
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    s.split_once('/')
        .is_some_and(|(owner, name)| part(owner) && part(name))
}

/// `owner/name` from any of the ways a GitHub remote is written.
fn github_slug(remote: &str) -> Option<String> {
    let rest = [
        "https://github.com/",
        "git@github.com:",
        "ssh://git@github.com/",
    ]
    .iter()
    .find_map(|p| remote.trim().strip_prefix(p))?;
    let slug = rest.trim_end_matches('/').trim_end_matches(".git");
    is_slug(slug).then(|| slug.to_string())
}

fn parse_repo(arg: &str, is_folder: impl Fn(&Path) -> bool) -> Result<RepoArg> {
    if arg.starts_with("https://") || arg.starts_with("http://") {
        return Ok(github_slug(arg).map_or_else(|| RepoArg::Url(arg.into()), RepoArg::GitHub));
    }
    let path = match (arg.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => PathBuf::from(arg),
    };
    if is_folder(&path) {
        return Ok(RepoArg::Folder(path));
    }
    if is_slug(arg) {
        return Ok(RepoArg::GitHub(arg.into()));
    }
    bail!("'{arg}' is not a folder here, a GitHub owner/name, or a URL")
}

struct Repo {
    label: String,
    workspace: Value,
}

/// The connection that can fetch `slug`, if one can. Best effort: a public
/// repository needs none, and the server reports a private one it cannot read.
async fn github_connection(client: &Client, slug: &str) -> Option<String> {
    let res = client.get("/v1/connections").await.ok()?;
    for c in res["connections"].as_array()? {
        if str_of(c, "provider") != "github" || str_of(c, "status") != "active" {
            continue;
        }
        let id = str_of(c, "id");
        let Ok(page) = client
            .get(&format!("/v1/connections/{id}/repos?per_page=100"))
            .await
        else {
            continue;
        };
        let has = page["repos"].as_array().is_some_and(|r| {
            r.iter()
                .any(|r| str_of(r, "full_name").eq_ignore_ascii_case(slug))
        });
        if has {
            return Some(id.to_string());
        }
    }
    None
}

async fn github_repo(client: &Client, slug: String) -> Repo {
    let mut workspace = json!({ "kind": "git_repository", "repository": slug });
    if let Some(id) = github_connection(client, &slug).await {
        workspace["connection_id"] = json!(id);
    }
    Repo {
        label: slug,
        workspace,
    }
}

async fn resolve_repo(client: &Client, arg: &str) -> Result<Repo> {
    match parse_repo(arg, |p| p.is_dir())? {
        RepoArg::GitHub(slug) => Ok(github_repo(client, slug).await),
        RepoArg::Url(url) => Ok(Repo {
            workspace: json!({ "kind": "git_repository", "clone_url": url }),
            label: url,
        }),
        RepoArg::Folder(path) => {
            let abs = std::fs::canonicalize(&path)
                .with_context(|| format!("cannot open {}", path.display()))?;
            // A control plane on this computer can copy the folder itself.
            if auth::is_loopback(&client.url) && !client.is_personal() {
                return Ok(Repo {
                    label: format!("a copy of {}", abs.display()),
                    workspace: json!({ "kind": "local_copy", "path": abs.to_string_lossy() }),
                });
            }
            // One elsewhere cannot, but it can fetch where the folder came from.
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(&abs)
                .args(["remote", "get-url", "origin"])
                .output();
            let slug = out
                .ok()
                .filter(|o| o.status.success())
                .and_then(|o| github_slug(&String::from_utf8_lossy(&o.stdout)))
                .ok_or_else(|| {
                    anyhow!(
                        "{} cannot read folders on this computer, and this one has no GitHub \
                         remote to fetch instead. Use owner/name",
                        auth::host(&client.url)
                    )
                })?;
            println!(
                "  {}",
                style::yellow(&format!(
                    "using {slug} from GitHub. Changes you have not pushed are not included"
                ))
            );
            Ok(github_repo(client, slug).await)
        }
    }
}

/// The agent's requirement slots that a computer fills.
fn device_slots(agent: &Value) -> Vec<String> {
    let latest = agent["revisions"]
        .as_array()
        .and_then(|r| r.iter().max_by_key(|r| r["rev"].as_i64().unwrap_or(0)));
    latest
        .and_then(|r| r["connection_requirements"].as_array())
        .into_iter()
        .flatten()
        .filter(|r| {
            r.pointer("/connector/url").and_then(Value::as_str) == Some(DEVICE_CONNECTOR_URL)
        })
        .map(|r| str_of(r, "slot").to_string())
        .collect()
}

async fn active_devices(client: &Client) -> Result<Vec<Value>> {
    let res = client.get("/v1/connections").await?;
    Ok(res["connections"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| str_of(c, "provider") == "device" && str_of(c, "status") == "active")
        .cloned()
        .collect())
}

// ─── One task ──────────────────────────────────────────────────────────────

pub struct Setup {
    pub agent: String,
    repo: Option<Repo>,
    /// Name and connection id of the chosen computer.
    device: Option<(String, String)>,
    autonomous: bool,
}

impl Setup {
    /// `agent` if given, else the one last picked on this server, else the
    /// default.
    pub async fn new(client: &Client, agent: Option<String>, repo: Option<String>) -> Result<Self> {
        let remembered = || {
            auth::Store::load()
                .ok()
                .and_then(|s| s.servers.get(&client.url)?.agent.clone())
        };
        Ok(Self {
            agent: agent
                .or_else(remembered)
                .unwrap_or_else(|| DEFAULT_AGENT.to_string()),
            repo: match repo {
                Some(r) => Some(resolve_repo(client, &r).await?),
                None => None,
            },
            device: None,
            autonomous: false,
        })
    }

    async fn request(&self, client: &Client, task: &str) -> Result<Value> {
        let mut body = json!({
            "agent": self.agent, "task": task, "autonomous": self.autonomous,
        });
        if let Some(repo) = &self.repo {
            body["workspace"] = repo.workspace.clone();
        }
        if let Some((name, id)) = &self.device {
            let agent = client.get(&format!("/v1/agents/{}", self.agent)).await?;
            let slots = device_slots(&agent);
            if slots.is_empty() {
                bail!(
                    "the agent {} cannot work on a computer, so {name} would be ignored. \
                     Choose another agent, or type /device off",
                    self.agent
                );
            }
            let map: Map<String, Value> = slots.into_iter().map(|s| (s, json!(id))).collect();
            body["bindings"] = Value::Object(map);
        }
        Ok(body)
    }
}

pub enum Ended {
    /// The run reached this status.
    At(String),
    /// The person walked away; the run did not.
    LeftRunning,
}

enum Interrupt {
    Stop,
    Leave,
    Watch,
}

fn parse_interrupt(line: &str) -> Interrupt {
    match line.trim().to_ascii_lowercase().as_str() {
        "s" | "stop" => Interrupt::Stop,
        "l" | "leave" => Interrupt::Leave,
        _ => Interrupt::Watch,
    }
}

/// Ctrl-C during a run. A second one means what the first usually does.
async fn ask_interrupt() -> Interrupt {
    use std::io::Write;
    print!(
        "\n  {}  →  ",
        style::bold("[s] stop the run   [l] leave it running   [Enter] keep watching")
    );
    let _ = std::io::stdout().flush();
    let mut answers = Answers::open();
    tokio::select! {
        line = answers.next() => line.map_or(Interrupt::Leave, |l| parse_interrupt(&l)),
        _ = tokio::signal::ctrl_c() => { println!(); Interrupt::Stop }
    }
}

/// Follow `id` to its end, offering the interrupt menu to a person at a
/// terminal. Without one Ctrl-C ends the CLI, as it does for `run`.
async fn follow_run(client: &Client, id: &str, opts: &FollowOpts) -> Result<Ended> {
    let mut f = Follower::conversation();
    loop {
        let following = follow::follow_from(client, id, opts, &mut f);
        if !opts.interactive {
            return following.await.map(Ended::At);
        }
        tokio::select! {
            status = following => return status.map(Ended::At),
            _ = tokio::signal::ctrl_c() => {}
        }
        match ask_interrupt().await {
            Interrupt::Watch => {}
            Interrupt::Leave => return Ok(Ended::LeftRunning),
            Interrupt::Stop => {
                match client
                    .post(&format!("/v1/sessions/{id}/cancel"), json!({}))
                    .await
                {
                    Ok(_) => println!("  {}", style::dim("stopping…")),
                    Err(e) => println!("  {} {e}", style::red("could not stop it:")),
                }
            }
        }
    }
}

async fn finish(client: &Client, id: &str, opts: &FollowOpts) -> Result<Ended> {
    match follow_run(client, id, opts).await? {
        Ended::At(_) => Ok(Ended::At(commands::print_outcome(client, id).await?)),
        Ended::LeftRunning => {
            println!(
                "  {}",
                style::dim(&format!(
                    "still running as {}. Come back with /watch, or {} watch {}",
                    short(id),
                    client.cli,
                    short(id)
                ))
            );
            Ok(Ended::LeftRunning)
        }
    }
}

/// The part of a run id people read. Long enough to be unique in practice:
/// ids are time-ordered, so a shorter prefix is shared by neighbours.
fn short(id: &str) -> &str {
    id.get(..18).unwrap_or(id)
}

/// Create the run and follow it. Returns its id with how it ended.
pub async fn run_task(
    client: &Client,
    setup: &Setup,
    task: &str,
    opts: &FollowOpts,
) -> Result<(String, Ended)> {
    let res = client
        .post("/v1/sessions", setup.request(client, task).await?)
        .await?;
    let id = str_of(&res["session"], "id").to_string();
    if id.is_empty() {
        bail!("the server created no run");
    }
    println!(
        "  {}",
        style::dim(&format!("run {} · {}", short(&id), setup.agent))
    );
    let ended = finish(client, &id, opts).await?;
    Ok((id, ended))
}

// ─── The prompt line ───────────────────────────────────────────────────────

#[derive(Default)]
struct Line {
    agents: Vec<String>,
    devices: Vec<String>,
}

impl Line {
    /// What could finish `line`, and where the unfinished word starts.
    fn candidates(&self, line: &str) -> (usize, Vec<String>) {
        if !line.starts_with('/') {
            return (0, Vec::new());
        }
        let Some((word, rest)) = line.split_once(' ') else {
            let hits = COMMANDS
                .iter()
                .filter(|(n, ..)| n.starts_with(line))
                .map(|(n, args, _)| {
                    if args.is_empty() {
                        n.to_string()
                    } else {
                        format!("{n} ")
                    }
                });
            return (0, hits.collect());
        };
        let names = match word {
            "/agent" => &self.agents,
            "/device" => &self.devices,
            _ => return (0, Vec::new()),
        };
        let hits = names.iter().filter(|n| n.starts_with(rest)).cloned();
        (word.len() + 1, hits.collect())
    }
}

impl Completer for Line {
    type Candidate = String;
    fn complete(
        &self,
        line: &str,
        pos: usize,
        _: &rustyline::Context<'_>,
    ) -> rustyline::Result<(usize, Vec<String>)> {
        Ok(self.candidates(&line[..pos]))
    }
}

impl Hinter for Line {
    type Hint = String;
    fn hint(&self, line: &str, pos: usize, _: &rustyline::Context<'_>) -> Option<String> {
        if line.is_empty() {
            return Some("what should it do?   / for commands".into());
        }
        if pos < line.len() {
            return None;
        }
        let (start, hits) = self.candidates(line);
        match hits.as_slice() {
            [one] => one
                .get(line.len() - start..)
                .filter(|h| !h.trim().is_empty())
                .map(str::to_string),
            _ => None,
        }
    }
}

impl Highlighter for Line {
    fn highlight_prompt<'b, 's: 'b, 'p: 'b>(&'s self, prompt: &'p str, _: bool) -> Cow<'b, str> {
        Cow::Owned(style::bold(prompt))
    }
    fn highlight_hint<'h>(&self, hint: &'h str) -> Cow<'h, str> {
        Cow::Owned(style::dim(hint))
    }
}

impl Validator for Line {}
impl Helper for Line {}

// ─── The session ───────────────────────────────────────────────────────────

struct Chat {
    client: Client,
    setup: Setup,
    opts: FollowOpts,
    /// The run `/show`, `/diff` and the rest mean when none is named.
    last: Option<String>,
}

/// What handling a line asks of the loop.
enum Next {
    Prompt,
    /// Sign in, then carry on with the new token.
    Login,
    Exit,
}

impl Chat {
    fn remember_agent(&self) {
        // Only for a saved sign-in, and never worth failing over.
        if let Ok(mut store) = auth::Store::load() {
            if let Some(s) = store.servers.get_mut(&self.client.url) {
                s.agent = Some(self.setup.agent.clone());
                let _ = store.save();
            }
        }
    }

    async fn agent(&mut self, arg: Option<&str>) -> Result<()> {
        let agents = commands::list_agents(&self.client).await?;
        let Some(name) = arg else {
            if agents.is_empty() {
                println!("  (no agents yet. Create one in the dashboard)");
            }
            for a in &agents {
                let name = str_of(a, "name");
                let mark = if name == self.setup.agent { "●" } else { " " };
                println!(
                    "  {mark} {}  {}",
                    style::bold(name),
                    style::dim(&timeline::clip(str_of(a, "description"), 80))
                );
            }
            return Ok(());
        };
        if !agents.iter().any(|a| str_of(a, "name") == name) {
            bail!("there is no agent named '{name}'. Type /agent to see them");
        }
        self.setup.agent = name.to_string();
        self.remember_agent();
        println!("  {name} will do the work");
        Ok(())
    }

    async fn device(&mut self, arg: Option<&str>) -> Result<()> {
        if arg == Some("off") {
            self.setup.device = None;
            println!("  no computer chosen");
            return Ok(());
        }
        let devices = active_devices(&self.client).await?;
        let Some(name) = arg else {
            if devices.is_empty() {
                println!(
                    "  (no computers enrolled. On one:  {} endpoint enroll --name <name>)",
                    self.client.cli
                );
            }
            let chosen = self.setup.device.as_ref().map(|(n, _)| n.as_str());
            for d in &devices {
                let name = str_of(d, "display_name");
                let mark = if chosen == Some(name) { "●" } else { " " };
                println!("  {mark} {}", style::bold(name));
            }
            return Ok(());
        };
        let id = bind::pick_connection(&devices, name)?;
        self.setup.device = Some((name.to_string(), id.to_string()));
        println!("  working on {name}");
        Ok(())
    }

    async fn repo(&mut self, arg: Option<&str>) -> Result<()> {
        match arg {
            Some("off") => self.setup.repo = None,
            Some(arg) => self.setup.repo = Some(resolve_repo(&self.client, arg).await?),
            None => {}
        }
        match &self.setup.repo {
            Some(r) => println!("  working on {}", r.label),
            None => println!("  no repository chosen: the agent's own default is used"),
        }
        Ok(())
    }

    fn auto(&mut self, arg: Option<&str>) -> Result<()> {
        match arg {
            Some("on") => self.setup.autonomous = true,
            Some("off") => self.setup.autonomous = false,
            None => {}
            Some(other) => bail!("'{other}' is not on or off"),
        }
        println!(
            "  {}",
            if self.setup.autonomous {
                "on: the policy decides alone, and anything it would ask about gets its fallback"
            } else {
                "off: you are asked when the policy wants a person"
            }
        );
        Ok(())
    }

    /// The run a command is about: the one named, else this session's last.
    fn run<'a>(&'a self, arg: Option<&'a str>) -> Option<&'a str> {
        arg.or(self.last.as_deref())
    }

    async fn command(&mut self, name: &str, arg: Option<&str>) -> Result<Next> {
        match name {
            "/help" => print_help(),
            "/exit" => return Ok(Next::Exit),
            "/login" => return Ok(Next::Login),
            "/logout" => {
                auth::logout(Some(self.client.url.clone()))?;
                return Ok(Next::Exit);
            }
            "/agent" => self.agent(arg).await?,
            "/device" => self.device(arg).await?,
            "/repo" => self.repo(arg).await?,
            "/auto" => self.auto(arg)?,
            "/runs" => commands::list_runs(&self.client).await?,
            "/show" => commands::show(&self.client, self.run(arg), false).await?,
            "/diff" => commands::diff(&self.client, self.run(arg)).await?,
            "/apply" => {
                let to = arg.map(str::to_string);
                commands::apply(&self.client, self.last.as_deref(), to, false).await?;
            }
            "/watch" => {
                let id = commands::resolve_id(&self.client, self.run(arg)).await?;
                finish(&self.client, &id, &self.opts).await?;
                self.last = Some(id);
            }
            "/stop" => {
                let id = commands::resolve_id(&self.client, self.run(arg)).await?;
                let res = self
                    .client
                    .post(&format!("/v1/sessions/{id}/cancel"), json!({}))
                    .await?;
                if res["cancelled"].as_bool() == Some(true) {
                    println!("  stopping {}", short(&id));
                } else {
                    println!("  {} had already ended", short(&id));
                }
            }
            other => bail!("{other} is not wired up"),
        }
        Ok(Next::Prompt)
    }

    async fn line(&mut self, line: &str) -> Result<Next> {
        match parse(line) {
            Input::Nothing => Ok(Next::Prompt),
            Input::Unknown(word) => bail!("there is no {word}. Type /help for the list"),
            Input::Command(name, arg) => self.command(name, arg).await,
            Input::Task(task) => {
                let (id, _) = run_task(&self.client, &self.setup, task, &self.opts).await?;
                self.last = Some(id);
                Ok(Next::Prompt)
            }
        }
    }

    fn banner(&self) {
        let mut on = String::new();
        if let Some(r) = &self.setup.repo {
            on = format!(" · {}", r.label);
        }
        println!(
            "\n  {}  {}",
            style::bold("fluidbox"),
            style::dim(auth::host(&self.client.url))
        );
        println!(
            "  {}{on}\n  {}\n",
            self.setup.agent,
            style::dim("each message starts a fresh run · /help for commands · Ctrl-D to leave")
        );
    }

    async fn completions(&self) -> Line {
        let names =
            |rows: Vec<Value>, key: &str| rows.iter().map(|r| str_of(r, key).to_string()).collect();
        let (agents, devices) = tokio::join!(
            commands::list_agents(&self.client),
            active_devices(&self.client)
        );
        Line {
            agents: names(agents.unwrap_or_default(), "name"),
            devices: names(devices.unwrap_or_default(), "display_name"),
        }
    }
}

fn editor() -> Result<Editor<Line, FileHistory>> {
    let config = rustyline::Config::builder()
        .completion_type(CompletionType::List)
        .auto_add_history(true)
        .build();
    let mut editor = Editor::with_config(config)?;
    if let Some(p) = auth::history_path() {
        let _ = editor.load_history(&p);
    }
    Ok(editor)
}

/// Run the session until the person leaves. `connect` rebuilds the client
/// after a new sign-in.
pub async fn session(
    client: Client,
    setup: Setup,
    opts: FollowOpts,
    connect: impl Fn() -> Result<Client>,
) -> Result<()> {
    let mut chat = Chat {
        client,
        setup,
        opts,
        last: None,
    };
    // Fails here, before a prompt, if the server or the sign-in is no good.
    chat.client.get("/v1/auth/me").await?;
    let mut editor = editor()?;
    editor.set_helper(Some(chat.completions().await));
    chat.banner();
    loop {
        // Blocking the task is fine: nothing else runs while we wait for input.
        let line = match tokio::task::block_in_place(|| editor.readline("› ")) {
            Ok(line) => line,
            Err(ReadlineError::Interrupted) => {
                println!("  {}", style::dim("Ctrl-D or /exit to leave"));
                continue;
            }
            Err(ReadlineError::Eof) => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        if let Some(p) = auth::history_path() {
            let _ = editor.append_history(&p);
        }
        match chat.line(&line).await {
            Ok(Next::Prompt) => {}
            Ok(Next::Exit) => return Ok(()),
            Ok(Next::Login) => {
                let url = chat.client.url.clone();
                let signed_in = auth::login(auth::LoginOpts {
                    url: Some(url),
                    org: None,
                    with_token: false,
                })
                .await
                .and_then(|_| connect());
                match signed_in {
                    Ok(client) => chat.client = client,
                    Err(e) => println!("  {} {e:#}", style::red("✖")),
                }
            }
            // One failed line does not end the session.
            Err(e) => println!("  {} {e:#}", style::red("✖")),
        }
        println!();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slash_is_never_a_task() {
        assert_eq!(
            parse("  check disk health "),
            Input::Task("check disk health")
        );
        assert_eq!(parse("   "), Input::Nothing);
        assert_eq!(parse("/agent ops"), Input::Command("/agent", Some("ops")));
        assert_eq!(parse("/quit"), Input::Command("/exit", None));
        // An unambiguous beginning is enough; an ambiguous one is refused.
        assert_eq!(parse("/ru"), Input::Command("/runs", None));
        assert_eq!(parse("/a"), Input::Unknown("/a"));
        assert_eq!(parse("/"), Input::Unknown("/"));
        assert_eq!(parse("/etc/hosts is wrong"), Input::Unknown("/etc/hosts"));
    }

    #[test]
    fn a_repository_can_be_named_any_usual_way() {
        let none = |_: &Path| false;
        let slug = || RepoArg::GitHub("acme/api".into());
        assert_eq!(parse_repo("acme/api", none).unwrap(), slug());
        assert_eq!(
            parse_repo("https://github.com/acme/api.git", none).unwrap(),
            slug()
        );
        assert_eq!(
            parse_repo("https://git.example/x.git", none).unwrap(),
            RepoArg::Url("https://git.example/x.git".into())
        );
        assert_eq!(
            parse_repo(".", |_| true).unwrap(),
            RepoArg::Folder(".".into())
        );
        assert!(parse_repo("nope", none).is_err());
        assert!(parse_repo("../nope", none).is_err());
    }

    #[test]
    fn github_remotes_are_recognised_and_others_are_not() {
        for r in [
            "https://github.com/acme/api",
            "git@github.com:acme/api.git\n",
            "ssh://git@github.com/acme/api.git",
        ] {
            assert_eq!(github_slug(r).as_deref(), Some("acme/api"), "{r}");
        }
        for r in [
            "https://github.com.evil.example/acme/api",
            "https://gitlab.com/acme/api",
            "https://github.com/acme",
            "",
        ] {
            assert_eq!(github_slug(r), None, "{r}");
        }
    }

    #[test]
    fn a_device_fills_only_device_slots_of_the_latest_revision() {
        let req = |slot: &str, url: &str| json!({ "slot": slot, "connector": { "url": url } });
        let agent = json!({ "revisions": [
            { "rev": 1, "connection_requirements": [req("old", DEVICE_CONNECTOR_URL)] },
            { "rev": 2, "connection_requirements": [
                req("laptop", DEVICE_CONNECTOR_URL), req("docs", "https://mcp.example") ] },
        ]});
        assert_eq!(device_slots(&agent), vec!["laptop"]);
        assert!(device_slots(&json!({})).is_empty());
    }

    #[test]
    fn completion_covers_commands_and_their_names() {
        let line = Line {
            agents: vec!["ops".into(), "opal".into()],
            devices: vec!["dev-machine-01".into()],
        };
        assert_eq!(line.candidates("/log").1, vec!["/login", "/logout"]);
        assert_eq!(
            line.candidates("/agent op"),
            (7, vec!["ops".into(), "opal".into()])
        );
        assert_eq!(
            line.candidates("/device d"),
            (8, vec!["dev-machine-01".into()])
        );
        assert!(line.candidates("fix the thing").1.is_empty());
    }

    #[test]
    fn every_listed_command_is_wired_up() {
        // `command` ends in a catch-all, so a listed name missing from it
        // would only be found by someone typing it.
        let source = include_str!("chat.rs");
        for (name, ..) in COMMANDS {
            assert!(
                source.contains(&format!("            \"{name}\" => ")),
                "{name} is listed but has no arm"
            );
        }
    }
}
