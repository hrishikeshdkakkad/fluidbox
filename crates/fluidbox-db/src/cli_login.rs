//! Browser-approved CLI sign-in: the one write that turns an approval into a
//! personal access token.
//!
//! The approval itself is a sealed, minutes-lived code (`cli_login.rs` in the
//! server), so there is no flow table to keep. Single use comes from the
//! primary key instead: the code carries the id its token will have, and a
//! second redemption collides with the first.

use crate::identity::{insert_audit, AuditEntry};
use crate::{scoped_tx, sha256_hex, TenantScope};
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

/// What an approved code authorizes. Every id was read from the approving
/// browser session, never from the CLI.
pub struct CliLoginGrant<'a> {
    pub token_id: Uuid,
    pub session_id: Uuid,
    pub membership_id: Uuid,
    pub user_id: Uuid,
    pub name: &'a str,
    pub expires_at: DateTime<Utc>,
    pub source_ip: &'a str,
}

/// Mint the token for an approved code. `false` means nothing was minted: the
/// code was already redeemed, or the approving session, membership, user or
/// organization is no longer live. The caller answers all of them alike.
///
/// The liveness join matters because the code outlives the approval by up to
/// its TTL: signing out, or being deactivated, inside that window must win.
pub async fn redeem_cli_login(
    pool: &PgPool,
    scope: TenantScope,
    grant: &CliLoginGrant<'_>,
    token_plain: &str,
) -> sqlx::Result<bool> {
    let display_prefix: String = token_plain.chars().take(12).collect();
    let mut tx = scoped_tx(pool, scope).await?;
    let minted: Option<Uuid> = sqlx::query_scalar(
        "insert into api_tokens
           (id, tenant_id, kind, membership_id, user_id, name, display_prefix, token_sha256, expires_at)
         select $1, m.tenant_id, 'pat', m.id, m.user_id, $6, $7, $8, $9
         from org_memberships m
         join users u on u.tenant_id = m.tenant_id and u.id = m.user_id
         join tenants t on t.id = m.tenant_id
         join user_sessions s on s.tenant_id = m.tenant_id and s.membership_id = m.id
         where m.tenant_id = $2 and m.id = $3 and m.user_id = $4 and s.id = $5
           and m.status = 'active' and u.status = 'active' and t.status = 'active'
           and s.revoked_at is null
           and s.idle_expires_at > now() and s.absolute_expires_at > now()
         on conflict (id) do nothing
         returning id",
    )
    .bind(grant.token_id)
    .bind(scope.tenant_id())
    .bind(grant.membership_id)
    .bind(grant.user_id)
    .bind(grant.session_id)
    .bind(grant.name)
    .bind(display_prefix)
    .bind(sha256_hex(token_plain))
    .bind(grant.expires_at)
    .fetch_optional(&mut *tx)
    .await?;
    if minted.is_none() {
        return Ok(false);
    }
    insert_audit(
        &mut tx,
        AuditEntry {
            tenant_id: Some(scope.tenant_id()),
            actor_kind: "user",
            actor_id: Some(&grant.user_id.to_string()),
            source_ip: Some(grant.source_ip),
            request_id: None,
            action: "cli.login",
            target: Some(&grant.token_id.to_string()),
            success: true,
            detail: None,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(true)
}
