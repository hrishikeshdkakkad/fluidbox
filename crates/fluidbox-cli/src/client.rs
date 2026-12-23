//! The HTTP client: a bearer token, the house `{"error": …}` envelope, and
//! failures that say what to do next.
//!
//! The two errors a first run actually hits are "nothing is listening" and
//! "wrong token". reqwest renders the first as `error sending request for url`
//! and the server answers the second with a bare 401; neither names the fix, so
//! both are translated here.

use anyhow::{anyhow, Result};
use serde_json::Value;
use std::time::Duration;

pub struct Client {
    http: reqwest::Client,
    pub url: String,
    token: String,
    /// How the user invoked the CLI (`./fluidbox`, `fluidbox`) — used verbatim
    /// in every command printed back, so it can be pasted.
    pub cli: String,
    /// Started by the checkout launcher, which is what makes `up` a command
    /// worth suggesting.
    launcher: bool,
}

/// How to bring the control plane up, phrased for how the CLI was started.
pub fn start_hint(cli: &str, launcher: bool) -> String {
    if launcher {
        format!("start it with:  {cli} up")
    } else {
        "start it from your fluidbox checkout:  ./fluidbox up   (or: just dev)".to_string()
    }
}

/// The same, for a server on another machine: nothing to start from here.
const REMOTE_HINT: &str = "check the address and your network connection";

pub fn unreachable_message(url: &str, hint: &str) -> String {
    format!("cannot reach the fluidbox control plane at {url} — nothing answered.\n  {hint}")
}

/// A non-success response, in words. `body` is the raw response text.
pub fn explain_status(status: u16, body: &str, url: &str, hint: &str) -> String {
    let detail = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string))
        .unwrap_or_else(|| body.trim().to_string());
    match status {
        401 => format!(
            "the control plane at {url} rejected this admin token (HTTP 401).\n  \
             FLUIDBOX_ADMIN_TOKEN must be the token the server booted with. If .env was \
             regenerated since, restart the control plane — {hint}"
        ),
        _ if detail.is_empty() => format!("the control plane answered HTTP {status}"),
        _ => format!("{detail} (HTTP {status})"),
    }
}

impl Client {
    pub fn new(url: String, token: String, cli: String, launcher: bool) -> Self {
        Self {
            http: reqwest::Client::new(),
            url: url.trim_end_matches('/').to_string(),
            token,
            cli,
            launcher,
        }
    }

    fn hint(&self) -> String {
        if crate::auth::is_loopback(&self.url) {
            start_hint(&self.cli, self.launcher)
        } else {
            REMOTE_HINT.to_string()
        }
    }

    /// Whether this is a person's own token rather than a deployment's admin
    /// token. The server decides what either may do; this only picks the words.
    pub fn is_personal(&self) -> bool {
        self.token.starts_with("fbx_pat_")
    }

    fn explain(&self, status: u16, body: &str) -> String {
        if status == 401 && self.is_personal() {
            return format!(
                "your sign-in to {} has expired or was revoked. Sign in again:  {} login",
                crate::auth::host(&self.url),
                self.cli
            );
        }
        explain_status(status, body, &self.url, &self.hint())
    }

    fn transport(&self, e: reqwest::Error) -> anyhow::Error {
        if e.is_connect() {
            anyhow!(unreachable_message(&self.url, &self.hint()))
        } else if e.is_timeout() {
            anyhow!(
                "the control plane at {} did not answer in time — it may be starting or overloaded",
                self.url
            )
        } else {
            anyhow!("request to {} failed: {e}", self.url)
        }
    }

    pub async fn get(&self, path: &str) -> Result<Value> {
        let res = self
            .http
            .get(format!("{}{}", self.url, path))
            .bearer_auth(&self.token)
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|e| self.transport(e))?;
        self.json(res).await
    }

    pub async fn post(&self, path: &str, body: Value) -> Result<Value> {
        let res = self
            .http
            .post(format!("{}{}", self.url, path))
            .bearer_auth(&self.token)
            .timeout(Duration::from_secs(60))
            .json(&body)
            .send()
            .await
            .map_err(|e| self.transport(e))?;
        self.json(res).await
    }

    /// Open the run's SSE stream, resuming after `last_seq` when it is non-zero
    /// (`Last-Event-ID` is the ledger `seq`, so a reconnect loses nothing).
    pub async fn open_stream(&self, id: &str, last_seq: i64) -> Result<reqwest::Response> {
        let mut req = self
            .http
            .get(format!("{}/v1/sessions/{}/events/stream", self.url, id))
            .bearer_auth(&self.token);
        if last_seq > 0 {
            req = req.header("last-event-id", last_seq.to_string());
        }
        let res = req.send().await.map_err(|e| self.transport(e))?;
        let status = res.status();
        if !status.is_success() {
            let body = res.text().await.unwrap_or_default();
            return Err(anyhow!(self.explain(status.as_u16(), &body)));
        }
        Ok(res)
    }

    async fn json(&self, res: reqwest::Response) -> Result<Value> {
        let status = res.status();
        let text = res.text().await.map_err(|e| self.transport(e))?;
        if !status.is_success() {
            return Err(anyhow!(self.explain(status.as_u16(), &text)));
        }
        Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "http://127.0.0.1:8787";

    #[test]
    fn an_unreachable_control_plane_names_the_command_that_starts_it() {
        let msg = unreachable_message(URL, &start_hint("./fluidbox", true));
        assert!(msg.contains("cannot reach the fluidbox control plane at http://127.0.0.1:8787"));
        assert!(msg.contains("start it with:  ./fluidbox up"), "{msg}");
        // The bare binary cannot run `up`; it must not pretend it can.
        let bare = start_hint("fluidbox", false);
        assert!(bare.contains("./fluidbox up"), "{bare}");
        assert!(bare.contains("just dev"), "{bare}");
    }

    #[test]
    fn a_rejected_token_says_which_token_and_how_it_drifts() {
        let msg = explain_status(
            401,
            r#"{"error":"unauthorized"}"#,
            URL,
            "start it with:  ./fluidbox up",
        );
        assert!(
            msg.contains("rejected this admin token (HTTP 401)"),
            "{msg}"
        );
        assert!(msg.contains("FLUIDBOX_ADMIN_TOKEN"), "{msg}");
    }

    #[test]
    fn the_house_error_envelope_is_unwrapped() {
        let msg = explain_status(404, r#"{"error":"agent 'nope' not found"}"#, URL, "");
        assert_eq!(msg, "agent 'nope' not found (HTTP 404)");
        // Not JSON, or JSON without `error`: the body is shown, never dropped.
        assert_eq!(
            explain_status(502, "bad gateway", URL, ""),
            "bad gateway (HTTP 502)"
        );
        assert_eq!(
            explain_status(500, "", URL, ""),
            "the control plane answered HTTP 500"
        );
    }
}
