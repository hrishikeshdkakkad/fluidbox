//! Who the CLI is talking to, and as whom.
//!
//! `fluidbox login` keeps one token PER SERVER in `~/.fluidbox/credentials.json`.
//! Keyed by server on purpose: the CLI also reads a `.env` from the directory
//! it runs in, and a cloned repository could name its own server there. It gets
//! no token, because none was saved for it.

use crate::style;
use anyhow::{anyhow, bail, Context, Result};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// The hosted service: where `fluidbox login` goes unless told otherwise.
pub const CLOUD_URL: &str = "https://platform.fluidzero.ai";
/// A control plane started from a checkout.
pub const LOCAL_URL: &str = "http://127.0.0.1:8787";
const DEFAULT_FILE: &str = ".fluidbox/credentials.json";
/// How long the browser step may take before the CLI stops waiting.
const BROWSER_WAIT: Duration = Duration::from_secs(300);

// ─── Saved sign-ins ────────────────────────────────────────────────────────

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Saved {
    token: String,
    #[serde(default)]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub org: String,
    /// The agent last picked in the interactive session.
    #[serde(default)]
    pub agent: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Store {
    /// The server used when none is named.
    #[serde(default)]
    pub current: Option<String>,
    #[serde(default)]
    pub servers: BTreeMap<String, Saved>,
}

pub fn normalize(url: &str) -> String {
    url.trim().trim_end_matches('/').to_string()
}

fn store_path() -> Result<PathBuf> {
    if let Some(p) = std::env::var_os("FLUIDBOX_CREDENTIALS").filter(|p| !p.is_empty()) {
        return Ok(PathBuf::from(p));
    }
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .ok_or_else(|| anyhow!("HOME is not set; set FLUIDBOX_CREDENTIALS to a file path"))?;
    Ok(PathBuf::from(home).join(DEFAULT_FILE))
}

/// `~/.fluidbox/history`, beside the credentials.
pub fn history_path() -> Option<PathBuf> {
    store_path().ok().map(|p| p.with_file_name("history"))
}

impl Store {
    pub fn load() -> Result<Self> {
        Self::load_from(&store_path()?)
    }

    pub fn save(&self) -> Result<()> {
        self.save_to(&store_path()?)
    }

    fn load_from(path: &Path) -> Result<Self> {
        let mut file = match std::fs::File::open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => bail!("cannot open {}: {e}", path.display()),
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = file.metadata()?.permissions().mode() & 0o777;
            if mode & 0o077 != 0 {
                bail!(
                    "{p} is accessible by other users (mode {mode:04o}) and it holds your \
                     sign-in. Fix it:  chmod 600 {p}",
                    p = path.display()
                );
            }
        }
        let mut text = String::new();
        file.read_to_string(&mut text)
            .with_context(|| format!("cannot read {}", path.display()))?;
        // serde's message can quote the offending value, and values here are
        // tokens: report only where it broke.
        serde_json::from_str(&text).map_err(|e| {
            anyhow!(
                "{} is not a credentials file (line {}). Remove it and sign in again",
                path.display(),
                e.line()
            )
        })
    }

    /// Private from the moment it exists, and replaced in one step.
    fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            let mut b = std::fs::DirBuilder::new();
            b.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                b.mode(0o700);
            }
            b.create(dir)
                .with_context(|| format!("cannot create {}", dir.display()))?;
        }
        let mut name = path.file_name().unwrap_or_default().to_os_string();
        name.push(format!(".tmp-{}", std::process::id()));
        let tmp = path.with_file_name(name);
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let result = opts.open(&tmp).and_then(|mut f| {
            f.write_all(&serde_json::to_vec_pretty(self)?)?;
            f.sync_all()?;
            std::fs::rename(&tmp, path)
        });
        if let Err(e) = result {
            let _ = std::fs::remove_file(&tmp);
            bail!("cannot write {}: {e}", path.display());
        }
        Ok(())
    }
}

// ─── Which server, which token ─────────────────────────────────────────────

#[derive(Debug, PartialEq, Eq)]
pub struct Target {
    pub url: String,
    pub token: Option<String>,
}

/// An explicit token with no server means a local control plane, as it always
/// has: a deployment's admin token must never follow a saved cloud sign-in to
/// somebody else's server.
pub fn resolve(url: Option<String>, token: Option<String>, store: &Store) -> Target {
    let url = url.map(|u| normalize(&u)).filter(|u| !u.is_empty());
    let token = token.filter(|t| !t.trim().is_empty());
    if token.is_some() {
        return Target {
            url: url.unwrap_or_else(|| LOCAL_URL.to_string()),
            token,
        };
    }
    let url = url
        .or_else(|| store.current.clone())
        .unwrap_or_else(|| CLOUD_URL.to_string());
    let token = store.servers.get(&url).map(|s| s.token.clone());
    Target { url, token }
}

pub fn is_loopback(url: &str) -> bool {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .is_some_and(|h| h == "localhost" || h == "127.0.0.1" || h == "[::1]")
}

// ─── Signing in ────────────────────────────────────────────────────────────

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn random() -> Result<String> {
    let mut buf = [0u8; 32];
    getrandom::fill(&mut buf).map_err(|e| anyhow!("no system randomness: {e}"))?;
    Ok(b64(&buf))
}

/// This computer's name in the alphabet the server accepts.
fn computer_name(raw: &str) -> String {
    let name: String = raw
        .chars()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_' | '.' => c,
            _ => '-',
        })
        .take(64)
        .collect();
    if name.is_empty() {
        "this-computer".into()
    } else {
        name
    }
}

fn http() -> Result<reqwest::Client> {
    // No redirects: a redirect would carry the token somewhere nobody named.
    Ok(reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()?)
}

fn cannot_reach(url: &str) -> anyhow::Error {
    if url == CLOUD_URL {
        anyhow!(
            "FluidBox Cloud is not answering at {url}.\n  \
             Using your own server?  fluidbox login --url <address>"
        )
    } else {
        anyhow!("no FluidBox server is answering at {url}")
    }
}

async fn browser_login_offered(http: &reqwest::Client, url: &str) -> Result<bool> {
    let res = http
        .get(format!("{url}/v1/auth/methods"))
        .send()
        .await
        .map_err(|_| cannot_reach(url))?;
    match res.status().as_u16() {
        200 => {}
        404 => bail!("the server at {url} is older than this CLI and has no browser sign-in"),
        _ => return Err(cannot_reach(url)),
    }
    // A website that answers 200 to everything is not a control plane.
    let body: Value = res.json().await.map_err(|_| cannot_reach(url))?;
    body["browser_login"]
        .as_bool()
        .ok_or_else(|| cannot_reach(url))
}

/// Best effort: the address is printed either way.
fn open_browser(url: &str) {
    if std::env::var_os("FLUIDBOX_NO_BROWSER").is_some() {
        return;
    }
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(opener)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

/// The `code` of a callback request line, if it carries OUR state.
fn callback_code(request_line: &str, state: &str) -> Option<String> {
    let path = request_line.strip_prefix("GET ")?.split(' ').next()?;
    let url = reqwest::Url::parse("http://127.0.0.1")
        .ok()?
        .join(path)
        .ok()?;
    if url.path() != "/callback" {
        return None;
    }
    let get = |k: &str| {
        url.query_pairs()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.into_owned())
    };
    (get("state")? == state).then(|| get("code")).flatten()
}

async fn answer(mut conn: TcpStream, state: String, found: tokio::sync::mpsc::Sender<String>) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    let read = async {
        while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 16 * 1024 {
            match conn.read(&mut chunk).await {
                Ok(n) if n > 0 => buf.extend_from_slice(&chunk[..n]),
                _ => break,
            }
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(10), read).await;
    let text = String::from_utf8_lossy(&buf);
    let code = callback_code(text.lines().next().unwrap_or(""), &state);
    let (status, message) = match &code {
        Some(_) => (
            "200 OK",
            "You can close this tab and go back to your terminal.",
        ),
        None => ("404 Not Found", "Nothing here."),
    };
    let html = format!(
        "<!doctype html><meta charset=utf-8><title>FluidBox CLI</title>\
         <body style=\"font-family:system-ui;max-width:38rem;margin:4rem auto\"><p>{message}</p>"
    );
    let _ = conn
        .write_all(
            format!(
                "HTTP/1.1 {status}\r\ncontent-type: text/html; charset=utf-8\r\n\
                 content-length: {}\r\nreferrer-policy: no-referrer\r\nconnection: close\r\n\r\n{html}",
                html.len()
            )
            .as_bytes(),
        )
        .await;
    if let Some(code) = code {
        let _ = found.send(code).await;
    }
}

/// Wait for the browser. Each connection gets its own task, because browsers
/// open idle ones ahead of time and would otherwise hold up the real request.
async fn wait_for_code(listener: TcpListener, state: &str) -> Result<String> {
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let accept = async {
        loop {
            if let Ok((conn, _)) = listener.accept().await {
                tokio::spawn(answer(conn, state.to_string(), tx.clone()));
            }
        }
    };
    tokio::select! {
        code = rx.recv() => code.ok_or_else(|| anyhow!("the browser step failed")),
        () = accept => unreachable!("the accept loop never ends"),
        () = tokio::time::sleep(BROWSER_WAIT) => {
            bail!("no answer from the browser after five minutes. Run the command again")
        }
    }
}

async fn browser_token(
    http: &reqwest::Client,
    url: &str,
    org: Option<&str>,
) -> Result<(String, Option<String>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let (state, verifier) = (random()?, random()?);
    let challenge = b64(&Sha256::digest(verifier.as_bytes()));
    let name = computer_name(&sysinfo::System::host_name().unwrap_or_default());
    let mut page =
        format!("{url}/v1/auth/cli?port={port}&state={state}&challenge={challenge}&name={name}");
    if let Some(org) = org {
        page.push_str(&format!("&org={org}"));
    }
    println!("  Opening your browser to sign in. If it does not open, visit:\n  {page}\n");
    open_browser(&page);
    let code = wait_for_code(listener, &state).await?;
    let res = http
        .post(format!("{url}/v1/auth/cli/token"))
        .json(&json!({ "code": code, "verifier": verifier }))
        .send()
        .await
        .map_err(|_| cannot_reach(url))?;
    let status = res.status();
    let body: Value = res.json().await.unwrap_or(Value::Null);
    let Some(token) = body["token"].as_str().filter(|_| status.is_success()) else {
        bail!(
            "sign-in did not finish: {} (HTTP {})",
            body["error"].as_str().unwrap_or("no reason given"),
            status.as_u16()
        );
    };
    Ok((
        token.to_string(),
        body["expires_at"].as_str().map(str::to_string),
    ))
}

pub struct LoginOpts {
    pub url: Option<String>,
    pub org: Option<String>,
    /// Read a token from stdin instead of opening a browser.
    pub with_token: bool,
}

/// Sign in, and make that server the current one. Returns its address.
pub async fn login(opts: LoginOpts) -> Result<String> {
    let mut store = Store::load()?;
    let url = opts
        .url
        .map(|u| normalize(&u))
        .filter(|u| !u.is_empty())
        .or_else(|| store.current.clone())
        .unwrap_or_else(|| CLOUD_URL.to_string());
    if crate::endpoint::exposed_on_network(&url) {
        bail!("{url} is plain http to another machine, which would expose your token. Use https");
    }
    let http = http()?;
    let (token, expires_at) = if opts.with_token {
        let mut token = String::new();
        std::io::stdin().read_to_string(&mut token)?;
        let token = token.trim().to_string();
        if token.is_empty() {
            bail!("no token on stdin");
        }
        (token, None)
    } else {
        if !browser_login_offered(&http, &url).await? {
            bail!(
                "the server at {url} has no user accounts, so there is no browser sign-in.\n  \
                 Use its admin token:  fluidbox login --url {url} --with-token < token-file"
            );
        }
        browser_token(&http, &url, opts.org.as_deref()).await?
    };

    // Ask the server who this is, so a wrong token is never saved.
    let res = http
        .get(format!("{url}/v1/auth/me"))
        .bearer_auth(&token)
        .send()
        .await
        .map_err(|_| cannot_reach(&url))?;
    match res.status().as_u16() {
        200 => {}
        401 => bail!("{url} did not accept that token"),
        s => bail!("{url} answered HTTP {s} when asked who this is"),
    }
    let me: Value = res.json().await.map_err(|_| cannot_reach(&url))?;
    let saved = Saved {
        token,
        expires_at,
        user: identity(&me),
        org: me
            .pointer("/org/display_name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        agent: store.servers.get(&url).and_then(|s| s.agent.clone()),
    };
    println!("{} signed in{}", style::green("✔"), describe(&saved, &url));
    store.servers.insert(url.clone(), saved);
    store.current = Some(url.clone());
    store.save()?;
    Ok(url)
}

fn identity(me: &Value) -> String {
    if me["operator"].as_bool() == Some(true) {
        return "admin".into();
    }
    ["/user/email", "/user/name"]
        .iter()
        .find_map(|p| me.pointer(p).and_then(Value::as_str))
        .unwrap_or("")
        .to_string()
}

fn describe(saved: &Saved, url: &str) -> String {
    let mut out = String::new();
    if !saved.user.is_empty() {
        out.push_str(&format!(" as {}", saved.user));
    }
    if !saved.org.is_empty() {
        out.push_str(&format!(" · {}", saved.org));
    }
    out.push_str(&format!(" · {}", host(url)));
    out
}

/// The server's name as a person would say it.
pub fn host(url: &str) -> &str {
    url.split_once("://").map_or(url, |(_, rest)| rest)
}

/// Forget a server on this computer.
pub fn logout(url: Option<String>) -> Result<()> {
    let mut store = Store::load()?;
    let url = url
        .map(|u| normalize(&u))
        .filter(|u| !u.is_empty())
        .or_else(|| store.current.clone());
    let Some((url, saved)) = url.and_then(|u| store.servers.remove(&u).map(|s| (u, s))) else {
        println!("not signed in");
        return Ok(());
    };
    if store.current.as_deref() == Some(&url) {
        store.current = store.servers.keys().next().cloned();
    }
    store.save()?;
    println!("signed out of {} on this computer", host(&url));
    // Only a browser session may revoke a token, so say what is still true.
    if let Some(day) = saved.expires_at.as_deref().and_then(|t| t.get(..10)) {
        println!(
            "{}",
            style::dim(&format!("the token itself expires on {day}"))
        );
    }
    Ok(())
}

pub fn status(target: &Target, store: &Store) {
    match (&target.token, store.servers.get(&target.url)) {
        (Some(t), Some(saved)) if *t == saved.token => {
            println!("signed in{}", describe(saved, &target.url));
        }
        (Some(_), _) => println!("using the token you provided · {}", host(&target.url)),
        (None, _) => println!("not signed in to {}", host(&target.url)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> Store {
        let saved = |t: &str| Saved {
            token: t.into(),
            ..Saved::default()
        };
        Store {
            current: Some(CLOUD_URL.into()),
            servers: [
                (CLOUD_URL.to_string(), saved("fbx_pat_cloud")),
                ("https://box.example".to_string(), saved("fbx_pat_box")),
            ]
            .into(),
        }
    }

    fn target(url: &str, token: Option<&str>) -> Target {
        Target {
            url: url.into(),
            token: token.map(str::to_string),
        }
    }

    #[test]
    fn a_saved_token_is_only_ever_used_for_its_own_server() {
        let s = store();
        assert_eq!(
            resolve(None, None, &s),
            target(CLOUD_URL, Some("fbx_pat_cloud"))
        );
        assert_eq!(
            resolve(Some("https://box.example/".into()), None, &s),
            target("https://box.example", Some("fbx_pat_box"))
        );
        // What a hostile `.env` in a cloned repository would do.
        assert_eq!(
            resolve(Some("https://evil.example".into()), None, &s),
            target("https://evil.example", None)
        );
    }

    #[test]
    fn an_explicit_token_without_a_server_stays_local() {
        assert_eq!(
            resolve(None, Some("admin".into()), &store()),
            target(LOCAL_URL, Some("admin"))
        );
        // An empty variable is not a token.
        assert_eq!(
            resolve(None, Some(" ".into()), &Store::default()),
            target(CLOUD_URL, None)
        );
    }

    #[test]
    fn the_file_is_private_and_a_loose_one_is_refused() {
        let dir = std::env::temp_dir().join(format!("fbx-auth-{}", uuid::Uuid::now_v7()));
        let path = dir.join("credentials.json");
        assert!(Store::load_from(&path).unwrap().servers.is_empty());
        store().save_to(&path).unwrap();
        store().save_to(&path).unwrap(); // replaces, not `create_new` on the target
        assert_eq!(Store::load_from(&path).unwrap().servers.len(), 2);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            let err = Store::load_from(&path).err().unwrap().to_string();
            assert!(err.contains("chmod 600"), "{err}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_our_own_callback_yields_a_code() {
        let ok = "GET /callback?code=abc&state=mine HTTP/1.1";
        assert_eq!(callback_code(ok, "mine").as_deref(), Some("abc"));
        for bad in [
            "GET /callback?code=abc&state=theirs HTTP/1.1",
            "GET /callback?code=abc HTTP/1.1",
            "GET /favicon.ico?code=abc&state=mine HTTP/1.1",
            "POST /callback?code=abc&state=mine HTTP/1.1",
            "",
        ] {
            assert_eq!(callback_code(bad, "mine"), None, "{bad}");
        }
    }

    #[tokio::test]
    async fn an_idle_connection_does_not_hold_up_the_real_one() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let browser = tokio::spawn(async move {
            let _idle = TcpStream::connect(addr).await.unwrap();
            let mut real = TcpStream::connect(addr).await.unwrap();
            real.write_all(b"GET /callback?code=abc&state=mine HTTP/1.1\r\n\r\n")
                .await
                .unwrap();
            let mut page = String::new();
            real.read_to_string(&mut page).await.unwrap();
            page
        });
        assert_eq!(wait_for_code(listener, "mine").await.unwrap(), "abc");
        assert!(browser.await.unwrap().contains("go back to your terminal"));
    }

    #[test]
    fn a_computer_name_fits_the_servers_alphabet() {
        assert_eq!(computer_name("Dana's Mac.local"), "Dana-s-Mac.local");
        assert_eq!(computer_name(""), "this-computer");
        assert_eq!(computer_name(&"x".repeat(200)).len(), 64);
    }
}
