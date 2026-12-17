//! The run loop: long-poll the control plane, decide, execute, report.

use anyhow::{Context, Result};
use chrono::Utc;
use fluidbox_core::device::{
    DeviceOperation, DeviceResult, PollRequest, PollResponse, PROTOCOL_VERSION,
};
use serde_json::Value;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use uuid::Uuid;

use super::admit::{audit_line, decide, failed, finish, Decision, SeenOps};
use super::config::{config_path, load_config, warn_if_exposed, EndpointConfig};
use super::exec::{enabled_set, run_capability};
use super::{
    BACKOFF_MAX, BACKOFF_MIN, EXIT_NOT_SERVED, IDLE_FLOOR, POLL_TIMEOUT, REPLAY_CAPACITY,
    RESULT_RETRIES, RESULT_TIMEOUT,
};

/// Exponential backoff for an unreachable or failing control plane.
pub struct Backoff {
    next: Duration,
}

impl Backoff {
    pub fn new() -> Self {
        Self { next: BACKOFF_MIN }
    }

    /// The delay to wait now; doubles the next one up to the cap.
    pub fn step(&mut self) -> Duration {
        let now = self.next;
        self.next = (self.next * 2).min(BACKOFF_MAX);
        now
    }

    pub fn reset(&mut self) {
        self.next = BACKOFF_MIN;
    }
}

impl Default for Backoff {
    fn default() -> Self {
        Self::new()
    }
}

/// How long to wait after an idle (`204`) poll that took `elapsed`. The
/// control plane parks a poll ~25 s, so a genuine idle answer is slow and
/// needs no pause; but anything that answers `204` instantly (a misconfigured
/// proxy, a buggy server build) would otherwise turn every enrolled endpoint
/// into a tight request loop. The floor caps that at one poll per second.
pub fn idle_pause(elapsed: Duration) -> Duration {
    IDLE_FLOOR.saturating_sub(elapsed)
}

/// What one poll came back with.
#[derive(Debug)]
pub enum PollOutcome {
    Work(Box<DeviceOperation>),
    /// A 200 whose body is not a well-formed operation, but which names the
    /// operation id — reported back as a failure so it is ledgered.
    Malformed(Uuid),
    Idle,
    Unauthorized,
    Disabled,
    Transient(String),
}

pub fn classify_poll(status: u16, body: &str) -> PollOutcome {
    match status {
        200 => match serde_json::from_str::<PollResponse>(body) {
            Ok(r) => PollOutcome::Work(Box::new(r.operation)),
            Err(e) => match serde_json::from_str::<Value>(body)
                .ok()
                .as_ref()
                .and_then(|v| v.pointer("/operation/operation_id"))
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
            {
                Some(id) => PollOutcome::Malformed(id),
                None => PollOutcome::Transient(format!("unreadable poll response: {e}")),
            },
        },
        204 => PollOutcome::Idle,
        401 => PollOutcome::Unauthorized,
        404 => PollOutcome::Disabled,
        s => PollOutcome::Transient(format!("the control plane answered HTTP {s}")),
    }
}

// ─── The run loop ───────────────────────────────────────────────────────────

/// How the loop ended.
enum Stop {
    Once,
    NotServed,
}

struct Endpoint {
    cfg: EndpointConfig,
    enabled: Vec<String>,
    seen: SeenOps,
    http: reqwest::Client,
}

pub(super) async fn serve(
    config: Option<PathBuf>,
    disable: &[String],
    once: bool,
    cli: &str,
) -> Result<u8> {
    let path = config_path(config)?;
    let cfg = load_config(&path, cli)?;
    let enabled = enabled_set(&cfg.capabilities, disable)?;
    warn_if_exposed(&cfg.control_url);
    let http = reqwest::Client::builder()
        // A redirect would carry the device token somewhere we did not name.
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("cannot build the HTTP client")?;
    eprintln!(
        "serving {} — capabilities: {} (Ctrl-C to stop)",
        cfg,
        enabled.join(", ")
    );
    let mut ep = Endpoint {
        cfg,
        enabled,
        seen: SeenOps::new(REPLAY_CAPACITY),
        http,
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {
            eprintln!("stopped");
            Ok(0)
        }
        stop = ep.serve_loop(once) => Ok(match stop {
            Stop::Once => 0,
            Stop::NotServed => EXIT_NOT_SERVED,
        }),
    }
}

impl Endpoint {
    fn url(&self, tail: &str) -> String {
        format!(
            "{}/v1/devices/{}{tail}",
            self.cfg.control_url.trim_end_matches('/'),
            self.cfg.device_id
        )
    }

    async fn serve_loop(&mut self, once: bool) -> Stop {
        let mut backoff = Backoff::new();
        loop {
            let started = Instant::now();
            match self.poll().await {
                PollOutcome::Idle => {
                    backoff.reset();
                    tokio::time::sleep(idle_pause(started.elapsed())).await;
                }
                PollOutcome::Work(op) => {
                    backoff.reset();
                    self.handle(*op).await;
                    if once {
                        return Stop::Once;
                    }
                }
                PollOutcome::Malformed(id) => {
                    backoff.reset();
                    eprintln!("operation {id}: unreadable; reported as refused");
                    self.deliver(failed(id, "the device could not read this operation"))
                        .await;
                    if once {
                        return Stop::Once;
                    }
                }
                PollOutcome::Unauthorized => {
                    eprintln!(
                        "the control plane at {} does not authorize this endpoint (HTTP 401): \
                         the device was revoked, or this identity belongs to another control \
                         plane. Enroll again to get a new identity.",
                        self.cfg.control_url
                    );
                    return Stop::NotServed;
                }
                PollOutcome::Disabled => {
                    eprintln!(
                        "device endpoints are disabled on the control plane at {} (HTTP 404); \
                         it must run with FLUIDBOX_DEVICES=1",
                        self.cfg.control_url
                    );
                    return Stop::NotServed;
                }
                PollOutcome::Transient(why) => {
                    let wait = backoff.step();
                    eprintln!("poll failed ({why}); retrying in {}s", wait.as_secs());
                    tokio::time::sleep(wait).await;
                }
            }
        }
    }

    async fn poll(&self) -> PollOutcome {
        let body = PollRequest {
            protocol: PROTOCOL_VERSION,
            client_version: env!("CARGO_PKG_VERSION").to_string(),
            platform: std::env::consts::OS.to_string(),
            capabilities: self.enabled.clone(),
        };
        let res = self
            .http
            .post(self.url("/poll"))
            .bearer_auth(self.cfg.token.expose())
            .timeout(POLL_TIMEOUT)
            .json(&body)
            .send()
            .await;
        let res = match res {
            Ok(r) => r,
            Err(e) => return PollOutcome::Transient(transport_reason(&e)),
        };
        let status = res.status().as_u16();
        match res.text().await {
            Ok(text) => classify_poll(status, &text),
            Err(e) => PollOutcome::Transient(transport_reason(&e)),
        }
    }

    /// Decide, execute, report, audit — one operation.
    async fn handle(&mut self, op: DeviceOperation) {
        let started = Instant::now();
        let decision = decide(
            &op,
            self.cfg.device_id,
            &self.enabled,
            &mut self.seen,
            Utc::now(),
        );
        let (result, verdict) = match decision {
            Decision::Refuse { code, message } => {
                (failed(op.operation_id, &message), format!("refused:{code}"))
            }
            Decision::Execute => finish(op.operation_id, run_capability(op.tool.clone()).await),
        };
        self.deliver(result).await;
        println!(
            "{}",
            audit_line(Utc::now(), &op, &verdict, started.elapsed().as_millis())
        );
    }

    /// Post a result: [`RESULT_TIMEOUT`] per attempt, up to [`RESULT_RETRIES`]
    /// retries on a transport error. A 404 means the control plane stopped
    /// waiting — nothing to do but move on.
    async fn deliver(&self, result: DeviceResult) {
        let id = result.operation_id;
        let url = self.url(&format!("/operations/{id}/result"));
        for attempt in 0..=RESULT_RETRIES {
            let sent = self
                .http
                .post(&url)
                .bearer_auth(self.cfg.token.expose())
                .timeout(RESULT_TIMEOUT)
                .json(&result)
                .send()
                .await;
            match sent {
                Ok(r) if r.status().is_success() => return,
                Ok(r) if r.status().as_u16() == 404 => {
                    eprintln!("operation {id}: the control plane no longer wants this result");
                    return;
                }
                Ok(r) => {
                    eprintln!(
                        "operation {id}: result refused (HTTP {})",
                        r.status().as_u16()
                    );
                    return;
                }
                Err(e) if attempt < RESULT_RETRIES => {
                    eprintln!(
                        "operation {id}: result not delivered ({}); retrying",
                        transport_reason(&e)
                    );
                }
                Err(e) => {
                    eprintln!(
                        "operation {id}: result not delivered ({}); giving up",
                        transport_reason(&e)
                    );
                }
            }
        }
    }
}

/// A transport error in words, without the request URL reqwest embeds (the
/// URL carries no secret, but keeps the line short).
fn transport_reason(e: &reqwest::Error) -> String {
    if e.is_connect() {
        "control plane unreachable".into()
    } else if e.is_timeout() {
        "timed out".into()
    } else {
        "transport error".into()
    }
}
