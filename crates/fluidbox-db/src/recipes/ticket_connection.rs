use crate::{scoped_tx, TenantScope};
use sqlx::PgPool;
use uuid::Uuid;

pub const TICKET_INVESTIGATOR_RECIPE_ID: Uuid =
    Uuid::from_u128(0x5eed0001_0000_4000_8000_000000000004);

/// Recover the original selection from existing official v1 deployments.
/// Consecutive URL-only successors inherit that selection. Removing the
/// requirement or changing its connector, mode, or explicit pin ends the
/// inheritance, including if a subsequent edit restores the original URL.
pub async fn legacy_ticket_connections(
    pool: &PgPool,
    scope: TenantScope,
    agent_id: Uuid,
    revision: i32,
    connector: &str,
) -> sqlx::Result<Vec<Option<String>>> {
    let mut tx = scoped_tx(pool, scope).await?;
    let ids = sqlx::query_scalar(
        "select i.params->>'tickets_connection'
           from recipe_instance_objects o
           join recipe_instances i on i.id = o.instance_id and i.tenant_id = o.tenant_id
          where o.tenant_id = $1 and o.object_id = $2
            and o.kind = 'agent' and o.slot = 'investigator'
            and i.recipe_id = $3 and i.recipe_version = 1
            and not exists (
                select 1 from agent_revisions r
                 where r.agent_id = o.object_id and r.rev < $4 and not exists (
                     select 1 from jsonb_array_elements(r.connection_requirements) req
                      where req->>'slot' = 'tickets' and req->>'binding_mode' = 'organization'
                        and req->'connector'->>'url' = $5
                        and req->>'organization_connection_id' is null
                 )
            )
          limit 2",
    )
    .bind(scope.tenant_id())
    .bind(agent_id)
    .bind(TICKET_INVESTIGATOR_RECIPE_ID)
    .bind(revision)
    .bind(connector)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(ids)
}
