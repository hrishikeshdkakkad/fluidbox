//! `fluidbox login`: a browser approves the CLI, and the CLI gets a personal
//! access token without anyone copying one.
//!
//!   1. The CLI listens on a loopback port and opens
//!      `GET /v1/auth/cli?port&state&challenge&name`. A signed-out browser goes
//!      through the ordinary org login first and comes back here.
//!   2. The page says who is signed in and which computer is asking. Approving
//!      is a CSRF-checked POST on the browser session.
//!   3. The browser is sent to `http://127.0.0.1:{port}/callback` with a sealed
//!      code, and the CLI redeems it with the PKCE verifier only it holds.
//!
//! Why loopback and not a device code: a device code can be approved by someone
//! who was sent the link, which hands their access to whoever sent it. Here the
//! code is delivered to the APPROVING machine, so a forwarded link gives the
//! sender nothing. The redirect host is a literal, never a parameter.
//!
//! "A PAT cannot mint a PAT" still holds: only a browser session can approve,
//! and redemption re-checks that same session is live (`redeem_cli_login`).

use crate::auth::{AuthContext, Principal, UserPrincipal};
use crate::error::{ApiError, ApiResult};
use crate::login::{client_ip, form_urlencode, html_escape, page, valid_slug};
use crate::oauth::{b64url, pkce_challenge, random_urlsafe};
use crate::seal::{Sealer, TRANSIT_CLI_LOGIN};
use crate::state::AppState;
use axum::extract::{ConnectInfo, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::Engine;
use chrono::Utc;
use fluidbox_db::{identity, CliLoginGrant, TenantScope};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::net::SocketAddr;
use uuid::Uuid;

/// Approval to redemption is one loopback redirect, so this is generous.
const CODE_TTL_SECS: i64 = 120;
/// Shorter than a hand-minted PAT's 90 days: signing in again is one click.
const TOKEN_TTL_SECS: i64 = 30 * 24 * 3600;
const REDEEM_PER_IP_PER_MIN: u32 = 30;
/// base64url of 32 bytes: a SHA-256 challenge, and what the CLI uses for state.
const B64_32_LEN: usize = 43;

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CliRequest {
    port: u16,
    state: String,
    challenge: String,
    /// The computer's name, shown on the approval page and kept as the token's.
    name: String,
    /// Skips the "which organization?" form when signing in is needed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    org: Option<String>,
}

fn is_urlsafe(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

impl CliRequest {
    /// Every field is attacker-writable (it is a URL), so the shapes are exact.
    fn validate(&self) -> Result<(), &'static str> {
        if self.port < 1024 {
            return Err("the callback port is out of range");
        }
        for v in [&self.state, &self.challenge] {
            if v.len() != B64_32_LEN || !is_urlsafe(v) {
                return Err("the request is malformed");
            }
        }
        let name_ok = !self.name.is_empty()
            && self.name.len() <= 64
            && self
                .name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
        if !name_ok {
            return Err("the computer name is malformed");
        }
        if self.org.as_deref().is_some_and(|o| !valid_slug(o)) {
            return Err("the organization is malformed");
        }
        Ok(())
    }

    /// Where a signed-out browser goes, carrying the way back here.
    fn login_location(&self) -> String {
        let back = format!(
            "/v1/auth/cli?port={}&state={}&challenge={}&name={}",
            self.port, self.state, self.challenge, self.name
        );
        let back = form_urlencode(&back);
        match &self.org {
            Some(org) => format!("/v1/auth/login/{org}/start?redirect_to={back}"),
            None => format!("/v1/auth/login?redirect_to={back}"),
        }
    }
}

/// `GET /v1/auth/methods`: how a CLI can sign in here. Unauthenticated, and it
/// says nothing an anonymous visitor to the login page cannot already see.
pub async fn methods(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "browser_login": state.cfg.require_sso && state.sealer.is_some(),
    }))
}

const PLAIN_CSP: &str = "default-src 'none'; style-src 'unsafe-inline'";

fn refuse(msg: &str) -> Response {
    page(
        StatusCode::BAD_REQUEST,
        "Connect the CLI",
        &format!(
            "<p>{}.</p><p>Run <code>fluidbox login</code> again.</p>",
            html_escape(msg)
        ),
        PLAIN_CSP,
        &[],
    )
}

/// The approving user and their browser session, or `None` for any principal
/// that is not a browser (operator, PAT).
fn browser_user(principal: &Principal) -> Option<(&UserPrincipal, Uuid)> {
    match principal {
        Principal::User(u) => match u.auth {
            AuthContext::BrowserSession { session_id, .. } => Some((u, session_id)),
            AuthContext::Pat { .. } => None,
        },
        Principal::Operator { .. } => None,
    }
}

/// `GET /v1/auth/cli`: the approval page.
pub async fn approve_page(
    principal: Result<Principal, ApiError>,
    State(state): State<AppState>,
    Query(req): Query<CliRequest>,
) -> Response {
    if let Err(e) = req.validate() {
        return refuse(e);
    }
    let principal = match principal {
        Ok(p) => p,
        Err(ApiError::Unauthorized) => {
            return (
                StatusCode::FOUND,
                [
                    (header::LOCATION, req.login_location()),
                    (header::CACHE_CONTROL, "no-store".to_string()),
                    (header::REFERRER_POLICY, "no-referrer".to_string()),
                ],
            )
                .into_response()
        }
        Err(e) => return e.into_response(),
    };
    let Some((user, _)) = browser_user(&principal) else {
        return refuse("connecting the CLI needs a signed-in browser");
    };
    let scope = TenantScope::assume(user.tenant_id);
    let who = match identity::get_user(&state.pool, scope, user.user_id).await {
        Ok(u) => u.and_then(|u| u.email).unwrap_or_default(),
        Err(e) => return ApiError::from(e).into_response(),
    };
    let org = match identity::get_org(&state.pool, scope).await {
        Ok(o) => o
            .map(|o| o.display_name.unwrap_or(o.slug))
            .unwrap_or_default(),
        Err(e) => return ApiError::from(e).into_response(),
    };
    approval_html(&req, &who, &org)
}

fn approval_html(req: &CliRequest, who: &str, org: &str) -> Response {
    let nonce = random_urlsafe();
    // Validated to `[A-Za-z0-9._-]`, so the JSON cannot close the script tag.
    let body = serde_json::to_string(req).expect("a plain struct serializes");
    let html = format!(
        "<p>The FluidBox CLI on <b>{name}</b> wants to use your account.</p>\
         <p>{who}<br>{org}</p>\
         <p>It will be able to do what you can do here, for 30 days.</p>\
         <p><button id=\"ok\" style=\"font:inherit;padding:.5rem 1.25rem\">Connect</button></p>\
         <p id=\"msg\" role=\"status\"></p>\
         <p><small>Did not run <code>fluidbox login</code> just now? Close this page.</small></p>\
         <script nonce=\"{nonce}\">\
         var b=document.getElementById('ok'),m=document.getElementById('msg');\
         b.onclick=function(){{b.disabled=true;\
         fetch('/v1/auth/cli/approve',{{method:'POST',\
         headers:{{'x-fluidbox-csrf':'1','content-type':'application/json'}},\
         body:JSON.stringify({body})}})\
         .then(function(r){{return r.json().then(function(j){{\
         if(!r.ok)throw new Error(j.error||'failed');location=j.redirect;}});}})\
         .catch(function(e){{b.disabled=false;m.textContent='Could not connect: '+e.message;}});\
         }};</script>",
        name = html_escape(&req.name),
        who = html_escape(who),
        org = html_escape(org),
    );
    page(
        StatusCode::OK,
        "Connect the CLI",
        &html,
        &format!("{PLAIN_CSP}; script-src 'nonce-{nonce}'; connect-src 'self'"),
        &[],
    )
}

/// The sealed approval. `purpose` repeats the AEAD purpose in the payload, as
/// the other transit tokens do, because legacy sealing carries no AAD.
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Code {
    purpose: String,
    token_id: Uuid,
    tenant_id: Uuid,
    session_id: Uuid,
    membership_id: Uuid,
    user_id: Uuid,
    challenge: String,
    name: String,
    exp: i64,
}

async fn seal_code(sealer: &Sealer, code: &Code) -> anyhow::Result<String> {
    let plain = serde_json::to_string(code)?;
    Ok(b64url(&sealer.seal_token(TRANSIT_CLI_LOGIN, &plain).await?))
}

/// Open and check everything that needs no database. One error for every
/// failure: which check refused is nobody's business but the log's.
async fn open_code(sealer: &Sealer, code: &str, verifier: &str, now: i64) -> Option<Code> {
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(code)
        .ok()?;
    let plain = sealer.open_token(TRANSIT_CLI_LOGIN, &raw).await.ok()?;
    let c: Code = serde_json::from_str(&plain).ok()?;
    (c.purpose == TRANSIT_CLI_LOGIN && now <= c.exp && pkce_challenge(verifier) == c.challenge)
        .then_some(c)
}

fn sealer(state: &AppState) -> ApiResult<&Sealer> {
    state
        .sealer
        .as_ref()
        .ok_or_else(|| ApiError::ServiceUnavailable("browser sign-in is not configured".into()))
}

/// `POST /v1/auth/cli/approve`: the button. The `Principal` extractor enforces
/// CSRF for a cookie-authenticated write.
pub async fn approve(
    principal: Principal,
    State(state): State<AppState>,
    Json(req): Json<CliRequest>,
) -> ApiResult<Json<Value>> {
    req.validate().map_err(|e| ApiError::BadRequest(e.into()))?;
    let (user, session_id) = browser_user(&principal).ok_or_else(|| {
        ApiError::Forbidden("connecting the CLI requires a browser session".into())
    })?;
    let code = seal_code(
        sealer(&state)?,
        &Code {
            purpose: TRANSIT_CLI_LOGIN.into(),
            token_id: Uuid::now_v7(),
            tenant_id: user.tenant_id,
            session_id,
            membership_id: user.membership_id,
            user_id: user.user_id,
            challenge: req.challenge,
            name: req.name,
            exp: Utc::now().timestamp() + CODE_TTL_SECS,
        },
    )
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))?;
    Ok(Json(json!({
        "redirect": format!(
            "http://127.0.0.1:{}/callback?code={code}&state={}",
            req.port, req.state
        ),
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Redeem {
    code: String,
    verifier: String,
}

/// `POST /v1/auth/cli/token`: code + verifier for a token, once.
/// Unauthenticated by design: the sealed code and its verifier are the auth.
pub async fn redeem(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<Redeem>,
) -> Response {
    let ip = client_ip(&headers, Some(peer), state.cfg.trust_forwarded_for);
    if !state
        .oidc
        .allow(&format!("cli:{ip}"), REDEEM_PER_IP_PER_MIN)
        .await
    {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({ "error": "too many sign-in attempts; wait a minute" })),
        )
            .into_response();
    }
    match redeem_inner(&state, &ip, &req).await {
        Ok(body) => ([(header::CACHE_CONTROL, "no-store")], Json(body)).into_response(),
        Err(e) => e.into_response(),
    }
}

async fn redeem_inner(state: &AppState, ip: &str, req: &Redeem) -> ApiResult<Value> {
    let spent = || ApiError::BadRequest("this sign-in expired or was already used".into());
    let code = open_code(
        sealer(state)?,
        &req.code,
        &req.verifier,
        Utc::now().timestamp(),
    )
    .await
    .ok_or_else(spent)?;
    let token = crate::tokens::mint_token();
    let expires_at = Utc::now() + chrono::Duration::seconds(TOKEN_TTL_SECS);
    let name = format!("cli: {}", code.name);
    let minted = fluidbox_db::redeem_cli_login(
        &state.pool,
        TenantScope::assume(code.tenant_id),
        &CliLoginGrant {
            token_id: code.token_id,
            session_id: code.session_id,
            membership_id: code.membership_id,
            user_id: code.user_id,
            name: &name,
            expires_at,
            source_ip: ip,
        },
        &token,
    )
    .await?;
    if !minted {
        return Err(spent());
    }
    Ok(json!({ "token": token, "expires_at": expires_at }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req() -> CliRequest {
        CliRequest {
            port: 49152,
            state: "s".repeat(B64_32_LEN),
            challenge: pkce_challenge("verifier"),
            name: "dev-machine.local".into(),
            org: None,
        }
    }

    fn code(now: i64) -> Code {
        Code {
            purpose: TRANSIT_CLI_LOGIN.into(),
            token_id: Uuid::now_v7(),
            tenant_id: Uuid::now_v7(),
            session_id: Uuid::now_v7(),
            membership_id: Uuid::now_v7(),
            user_id: Uuid::now_v7(),
            challenge: pkce_challenge("verifier"),
            name: "laptop".into(),
            exp: now + CODE_TTL_SECS,
        }
    }

    #[test]
    fn only_exact_shapes_are_accepted() {
        assert!(req().validate().is_ok());
        type Breakage = fn(&mut CliRequest);
        let bad: [(&str, Breakage); 7] = [
            ("privileged port", |r| r.port = 80),
            ("short state", |r| r.state = "abc".into()),
            ("state with a separator", |r| {
                r.state = "&".repeat(B64_32_LEN)
            }),
            ("not a digest", |r| r.challenge = "abc".into()),
            ("markup in the name", |r| r.name = "</script>".into()),
            ("empty name", |r| r.name = String::new()),
            ("org that is a path", |r| r.org = Some("../x".into())),
        ];
        for (what, break_it) in bad {
            let mut r = req();
            break_it(&mut r);
            assert!(r.validate().is_err(), "accepted: {what}");
        }
    }

    #[test]
    fn signing_in_first_returns_to_the_approval_page() {
        let mut r = req();
        let loc = r.login_location();
        assert!(loc.starts_with("/v1/auth/login?redirect_to=%2Fv1%2Fauth%2Fcli%3Fport%3D49152"));
        r.org = Some("acme".into());
        assert!(r
            .login_location()
            .starts_with("/v1/auth/login/acme/start?redirect_to="));
    }

    #[tokio::test]
    async fn a_code_opens_only_for_its_verifier_and_only_in_time() {
        let sealer = Sealer::from_key_string(&"ab".repeat(32)).unwrap();
        let now = 1_000_000;
        let sealed = seal_code(&sealer, &code(now)).await.unwrap();
        assert!(open_code(&sealer, &sealed, "verifier", now).await.is_some());
        assert!(open_code(&sealer, &sealed, "other", now).await.is_none());
        let late = now + CODE_TTL_SECS + 1;
        assert!(open_code(&sealer, &sealed, "verifier", late)
            .await
            .is_none());
        assert!(open_code(&sealer, "junk", "verifier", now).await.is_none());
    }

    #[tokio::test]
    async fn another_flows_token_is_not_a_code() {
        let sealer = Sealer::from_key_string(&"ab".repeat(32)).unwrap();
        let mut foreign = code(1);
        foreign.purpose = "login".into();
        let sealed = seal_code(&sealer, &foreign).await.unwrap();
        assert!(open_code(&sealer, &sealed, "verifier", 1).await.is_none());
    }
}
