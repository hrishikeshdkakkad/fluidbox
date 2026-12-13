//! Private manifests and durable transfer checkpoints. All mutations acquire
//! the session row and the finalization claim in the same lock order.
use crate::{scoped_tx, TenantScope};
use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

#[derive(Clone, Copy)]
pub struct Driver {
    pub scope: TenantScope,
    pub session: Uuid,
    pub epoch: i64,
    pub claim: i32,
}

#[derive(sqlx::FromRow, serde::Serialize, Debug)]
pub struct Output {
    pub id: Uuid,
    pub representation: String,
    pub status: String,
    pub verified: i64,
    pub bytes: i64,
    pub sha256: Option<String>,
    pub reason: Option<String>,
    pub expires_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(sqlx::FromRow)]
pub struct Block {
    pub object_id: Uuid,
    pub size: i32,
    pub sha256: String,
}

async fn audit(
    mut tx: Transaction<'static, Postgres>,
    scope: TenantScope,
    session: Uuid,
    view: &str,
    status: &str,
    reason: Option<&str>,
) -> sqlx::Result<()> {
    use fluidbox_core::event::{Actor, EventBody, EventEnvelope, Redactor};
    let event = Redactor::default().scrub(EventEnvelope::new(
        session,
        Actor::System,
        EventBody::WorkspaceOutput {
            representation: view.into(),
            status: status.into(),
            reason: reason.map(str::to_owned),
        },
    ));
    let seq = crate::events::append_event_in_tx(&mut tx, scope, &event).await?;
    crate::events::commit_and_mirror_events(tx, scope, &[event], &[seq]).await
}

impl Driver {
    pub async fn transaction(self, pool: &PgPool) -> sqlx::Result<Transaction<'static, Postgres>> {
        let mut tx = scoped_tx(pool, self.scope).await?;
        sqlx::query(
            "select id from sessions where id=$1 and tenant_id=$2 and status='finalizing'
            and orchestrator_epoch=$3 and orchestrator_lease_until>clock_timestamp() for update",
        )
        .bind(self.session)
        .bind(self.scope.tenant_id())
        .bind(self.epoch)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query("select session_id from session_finalizations where session_id=$1 and attempts=$2 and claimed_at is not null for update")
            .bind(self.session).bind(self.claim).fetch_one(&mut *tx).await?;
        Ok(tx)
    }

    pub async fn renew(self, pool: &PgPool, ttl: i64) -> sqlx::Result<()> {
        let mut tx = self.transaction(pool).await?;
        sqlx::query("update sessions set orchestrator_lease_until=now()+make_interval(secs=>$2) where id=$1")
            .bind(self.session).bind(ttl as f64).execute(&mut *tx).await?;
        sqlx::query("update session_finalizations set claimed_at=now() where session_id=$1")
            .bind(self.session)
            .execute(&mut *tx)
            .await?;
        tx.commit().await
    }

    pub async fn begin(self, pool: &PgPool, view: &str, source: &str) -> sqlx::Result<Output> {
        let mut tx = self.transaction(pool).await?;
        let row:Output=sqlx::query_as("update workspace_outputs set
             status=case when status='pending' then 'in_progress' else status end,
             source=coalesce(source,$4)
             where tenant_id=$1 and session_id=$2 and representation=$3
               and (source is null or source=$4 or status in ('complete','incomplete','expired','failed'))
             returning *")
            .bind(self.scope.tenant_id()).bind(self.session).bind(view).bind(source).fetch_one(&mut *tx).await?;
        if row.status == "in_progress" {
            // Rebuild the unpublished index while replaying verified blocks.
            sqlx::query("delete from workspace_entries where output_id=$1")
                .bind(row.id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(row)
    }

    pub async fn reserve(self, pool: &PgPool, id: Uuid, n: i64, b: &Block) -> sqlx::Result<()> {
        let mut tx = self.transaction(pool).await?;
        sqlx::query("insert into workspace_blocks(object_id,tenant_id,output_id,ordinal,sha256,size)
            select $1,tenant_id,id,$2,$3,$4 from workspace_outputs where id=$5 and session_id=$6 and status='in_progress' and verified=$2 returning object_id")
            .bind(b.object_id).bind(n).bind(&b.sha256).bind(b.size).bind(id).bind(self.session).fetch_one(&mut *tx).await?;
        tx.commit().await
    }

    pub async fn checkpoint(self, pool: &PgPool, id: Uuid, n: i64, b: &Block) -> sqlx::Result<()> {
        let mut tx = self.transaction(pool).await?;
        sqlx::query("update workspace_blocks set verified=true where object_id=$1 and output_id=$2 and ordinal=$3 and not verified returning object_id")
            .bind(b.object_id).bind(id).bind(n).fetch_one(&mut *tx).await?;
        sqlx::query("update workspace_outputs set verified=verified+1,failures=0,reason=null where id=$1 and session_id=$2 and verified=$3 and status='in_progress' returning id")
            .bind(id).bind(self.session).bind(n).fetch_one(&mut *tx).await?;
        tx.commit().await
    }

    pub async fn entries(
        self,
        pool: &PgPool,
        id: Uuid,
        initial: bool,
        items: &[Value],
    ) -> sqlx::Result<()> {
        let mut tx = self.transaction(pool).await?;
        sqlx::query(
            "select id from workspace_outputs where id=$1 and session_id=$2
            and representation='capture' and status='in_progress' for update",
        )
        .bind(id)
        .bind(self.session)
        .fetch_one(&mut *tx)
        .await?;
        // Conflicting final records affect zero rows or cause a cardinality
        // violation. Both abort the batch. Initial duplicates violate the PK.
        let statement = if initial {
            "insert into workspace_entries(tenant_id,output_id,entry_id,initial)
             select $1,$2,r.id,r.meta from jsonb_to_recordset($3) as r(id text,meta jsonb)"
        } else {
            "insert into workspace_entries(tenant_id,output_id,entry_id,result,start_byte)
             select $1,$2,r.id,r.meta,r.pos from jsonb_to_recordset($3) as r(id text,meta jsonb,pos bigint)
             on conflict(output_id,entry_id) do update set result=excluded.result,start_byte=excluded.start_byte
             where workspace_entries.result is null"
        };
        let rows = sqlx::query(statement)
            .bind(self.scope.tenant_id())
            .bind(id)
            .bind(sqlx::types::Json(items))
            .execute(&mut *tx)
            .await?;
        if rows.rows_affected() != items.len() as u64 {
            return Err(sqlx::Error::Protocol("duplicate snapshot entry".into()));
        }
        tx.commit().await
    }

    pub async fn publish(
        self,
        pool: &PgPool,
        id: Uuid,
        bytes: i64,
        hash: &str,
        incomplete: bool,
        ttl: u64,
    ) -> sqlx::Result<()> {
        let mut tx = self.transaction(pool).await?;
        let bad:bool=sqlx::query_scalar("select exists (
            select 1 from workspace_entries e
            left join workspace_entries p on p.output_id=e.output_id and p.entry_id=coalesce(e.result,e.initial)->>'parent'
            where e.output_id=$1 and coalesce(e.result,e.initial)->>'parent'<>''
            and ((e.initial is not null and p.initial->>'kind' is distinct from 'directory')
            or (e.result is not null and p.result->>'kind' is distinct from 'directory')))")
            .bind(id).fetch_one(&mut *tx).await?;
        if bad {
            return Err(sqlx::Error::Protocol("invalid manifest parent".into()));
        }
        let view:String=sqlx::query_scalar("update workspace_outputs set status=$1,bytes=$2,sha256=$3,expires_at=now()+make_interval(secs=>$4),reason=$5
            where id=$6 and session_id=$7 and status='in_progress' returning representation")
            .bind(if incomplete{"incomplete"}else{"complete"}).bind(bytes).bind(hash).bind(ttl as f64)
            .bind(incomplete.then_some("unreadable_entries")).bind(id).bind(self.session).fetch_one(&mut *tx).await?;
        audit(
            tx,
            self.scope,
            self.session,
            &view,
            if incomplete { "incomplete" } else { "complete" },
            incomplete.then_some("unreadable_entries"),
        )
        .await
    }

    /// Retry a failed transfer while retaining the source. A new durable
    /// checkpoint resets this consecutive-failure budget.
    pub async fn failure(
        self,
        pool: &PgPool,
        view: &str,
        reason: &str,
        retry: bool,
    ) -> sqlx::Result<bool> {
        let mut tx = self.transaction(pool).await?;
        let again:Option<bool>=sqlx::query_scalar("update workspace_outputs set failures=failures+1,reason=$3,
            status=case when $4 and failures<2 then 'in_progress' else 'failed' end
            where session_id=$1 and representation=$2 and status in ('pending','in_progress') returning status='in_progress'")
            .bind(self.session).bind(view).bind(reason).bind(retry).fetch_optional(&mut *tx).await?;
        if again == Some(true) {
            sqlx::query("update session_finalizations set claimed_at=null where session_id=$1")
                .bind(self.session)
                .execute(&mut *tx)
                .await?;
        }
        if let Some(retry) = again {
            audit(
                tx,
                self.scope,
                self.session,
                view,
                if retry { "retrying" } else { "failed" },
                Some(reason),
            )
            .await?;
        } else {
            tx.commit().await?
        }
        Ok(again == Some(true))
    }
}

pub async fn list(pool: &PgPool, scope: TenantScope, sid: Uuid) -> sqlx::Result<Vec<Output>> {
    let mut tx = scoped_tx(pool, scope).await?;
    let rows=sqlx::query_as("select id,representation,case when expires_at<=now() then 'expired' else status end status,
        verified,bytes,sha256,reason,expires_at from workspace_outputs where tenant_id=$1 and session_id=$2 order by representation")
        .bind(scope.tenant_id()).bind(sid).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    Ok(rows)
}

pub async fn block(
    pool: &PgPool,
    scope: TenantScope,
    sid: Uuid,
    id: Uuid,
    n: i64,
) -> sqlx::Result<Block> {
    let mut tx = scoped_tx(pool, scope).await?;
    let b=sqlx::query_as("select b.* from workspace_blocks b join workspace_outputs o on o.id=b.output_id
        where o.tenant_id=$1 and o.session_id=$2 and o.id=$3 and b.ordinal=$4 and b.verified
        and (o.status='in_progress' or (o.status in ('complete','incomplete') and o.expires_at>now()))")
        .bind(scope.tenant_id()).bind(sid).bind(id).bind(n).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    Ok(b)
}

pub async fn page(
    pool: &PgPool,
    scope: TenantScope,
    sid: Uuid,
    after: &str,
    limit: i64,
    exact: Option<&str>,
) -> sqlx::Result<Vec<Value>> {
    let mut tx = scoped_tx(pool, scope).await?;
    let rows=sqlx::query_scalar("select coalesce(e.result,e.initial) || jsonb_build_object(
            'id',entry_id,'change',case when result is null then 'deleted'
                when initial is null then 'added' when initial=result then 'unchanged' else 'modified' end,
            'start_byte',start_byte,'output',o.id)
        from workspace_entries e join workspace_outputs o on o.id=e.output_id
        where o.tenant_id=$1 and o.session_id=$2 and o.representation='capture'
        and o.status in ('complete','incomplete') and o.expires_at>now()
        and entry_id>$3 and ($5::text is null or entry_id=$5) order by entry_id limit $4")
        .bind(scope.tenant_id()).bind(sid).bind(after).bind(limit).bind(exact).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    Ok(rows)
}

/// Revoke access atomically. Physical cleanup is durable and idempotent.
pub async fn expire(pool: &PgPool, scope: TenantScope, sid: Uuid) -> sqlx::Result<()> {
    let mut tx = scoped_tx(pool, scope).await?;
    let result = sqlx::query(
        "update workspace_outputs set status='expired',expires_at=now()
        where session_id=$1 and tenant_id=$2 and status in ('complete','incomplete')",
    )
    .bind(sid)
    .bind(scope.tenant_id())
    .execute(&mut *tx)
    .await?;
    if result.rows_affected() > 0 {
        audit(tx, scope, sid, "all", "expired", None).await
    } else {
        tx.commit().await
    }
}
