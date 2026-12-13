use sqlx::PgPool;
use uuid::Uuid;

/// Reclaim only revoked/expired payloads or abandoned, unverified staging.
/// Verified checkpoints stay pinned throughout a retry. Claim a bounded
/// deletion batch with a retry delay so an outage cannot starve later keys.
pub async fn expired_output_blocks(pool: &PgPool) -> sqlx::Result<Vec<Uuid>> {
    let mut tx = crate::worker_tx(pool).await?;
    sqlx::query("update workspace_outputs set status='expired' where id in
        (select id from workspace_outputs where status in ('complete','incomplete') and expires_at<=now()
        order by expires_at limit 100 for update skip locked)").execute(&mut *tx).await?;
    sqlx::query(
        "delete from workspace_entries where ctid in (
        select e.ctid from workspace_entries e join workspace_outputs o on o.id=e.output_id
        where o.status in ('failed','expired') limit 5000)",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "delete from workspace_blocks where object_id in (
        select b.object_id from workspace_blocks b join workspace_outputs o on o.id=b.output_id
        where o.status in ('failed','expired') or
        (not b.verified and b.created_at<now()-interval '1 hour'
         and not exists(select 1 from session_finalizations f where f.session_id=o.session_id))
        limit 256 for update of b skip locked)",
    )
    .execute(&mut *tx)
    .await?;
    let ids = sqlx::query_scalar(
        "update workspace_reclamation set due_at=now()+interval '5 minutes'
        where object_id in (select object_id from workspace_reclamation where due_at<=now()
        order by due_at limit 256 for update skip locked) returning object_id",
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(ids)
}

pub async fn confirm_output_removal(pool: &PgPool, id: Uuid) -> sqlx::Result<()> {
    let mut tx = crate::worker_tx(pool).await?;
    sqlx::query("delete from workspace_reclamation where object_id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}
