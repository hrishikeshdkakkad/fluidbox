//! Agents and their append-only revisions.

use crate::scope::{scoped_tx, TenantScope};
use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, sqlx::FromRow, serde::Serialize)]
pub struct AgentRow {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub name: String,
    pub description: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, sqlx::FromRow, serde::Serialize)]
pub struct AgentRevisionRow {
    pub id: Uuid,
    pub agent_id: Uuid,
    pub rev: i32,
    pub harness: String,
    pub runner_image: String,
    pub model: String,
    pub reasoning_effort: Option<String>,
    pub system_prompt: Option<String>,
    pub policy_id: Uuid,
    pub budgets: Value,
    pub capability_bundles: Value,
    /// Optional WorkspaceSpec jsonb — the agent's default workspace.
    pub default_workspace: Option<Value>,
    /// Brokered connection requirements (design :349-389): a validated
    /// `Vec<ConnectionRequirement>` jsonb (slot / connector / tools / mode).
    /// Append-only with the revision; validated app-side, never an FK
    /// (agent_revisions has no tenant column). Defaults to `[]`.
    pub connection_requirements: Value,
    /// The DECLARED sandbox network request (a `NetworkRequest` jsonb: mode +
    /// targets + duration). `None` = offline, which is what every revision
    /// written before governed networking means — and keeps meaning.
    pub network: Option<Value>,
    pub created_at: DateTime<Utc>,
}

pub struct NewAgentRevision<'a> {
    pub harness: &'a str,
    pub runner_image: &'a str,
    pub model: &'a str,
    pub reasoning_effort: Option<&'a str>,
    pub system_prompt: Option<&'a str>,
    pub policy_id: Uuid,
    pub budgets: &'a Value,
    pub default_workspace: Option<&'a Value>,
    pub capability_bundles: &'a Value,
    pub connection_requirements: &'a Value,
    pub network: Option<&'a Value>,
}

// ─── Agents & revisions ───────────────────────────────────────────────────

/// Internal bootstrap upsert. Public registration uses [`register_agent`].
pub async fn create_agent(
    pool: &PgPool,
    scope: TenantScope,
    name: &str,
    description: Option<&str>,
) -> sqlx::Result<AgentRow> {
    let mut tx = scoped_tx(pool, scope).await?;

    let __rls_out = sqlx::query_as(
        "insert into agents (id, tenant_id, name, description) values ($1,$2,$3,$4)
         on conflict (tenant_id, name) do update set description = excluded.description
         returning *",
    )
    .bind(Uuid::now_v7())
    .bind(scope.tenant_id())
    .bind(name)
    .bind(description)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(__rls_out)
}

/// Inserts an identity and its first revision together. An existing name leaves
/// both the identity and its history untouched and returns `None`.
pub async fn register_agent(
    pool: &PgPool,
    scope: TenantScope,
    name: &str,
    description: Option<&str>,
    revision: NewAgentRevision<'_>,
) -> sqlx::Result<Option<(AgentRow, AgentRevisionRow)>> {
    let mut tx = scoped_tx(pool, scope).await?;
    let tenant_id = scope.tenant_id();
    let agent: Option<AgentRow> = sqlx::query_as(
        "insert into agents (id, tenant_id, name, description) values ($1,$2,$3,$4)
         on conflict (tenant_id, name) do nothing
         returning *",
    )
    .bind(Uuid::now_v7())
    .bind(tenant_id)
    .bind(name)
    .bind(description)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(agent) = agent else {
        tx.rollback().await?;
        return Ok(None);
    };
    let revision = insert_agent_revision_tx(&mut tx, tenant_id, agent.id, 0, revision).await?;
    tx.commit().await?;
    Ok(Some((agent, revision)))
}

pub async fn list_agents(
    pool: &PgPool,
    scope: TenantScope,
    limit: Option<i64>,
    offset: i64,
) -> sqlx::Result<Vec<AgentRow>> {
    let mut tx = scoped_tx(pool, scope).await?;

    let __rls_out = sqlx::query_as(
        "select * from agents where tenant_id = $1 order by name, id limit $2 offset $3",
    )
    .bind(scope.tenant_id())
    .bind(limit)
    .bind(offset)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(__rls_out)
}

pub async fn get_agent(
    pool: &PgPool,
    scope: TenantScope,
    id: Uuid,
) -> sqlx::Result<Option<AgentRow>> {
    let mut tx = scoped_tx(pool, scope).await?;

    let __rls_out = sqlx::query_as("select * from agents where id = $1 and tenant_id = $2")
        .bind(id)
        .bind(scope.tenant_id())
        .fetch_optional(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(__rls_out)
}

pub async fn get_agent_by_name(
    pool: &PgPool,
    scope: TenantScope,
    name: &str,
) -> sqlx::Result<Option<AgentRow>> {
    let mut tx = scoped_tx(pool, scope).await?;

    let __rls_out = sqlx::query_as("select * from agents where tenant_id = $1 and name = $2")
        .bind(scope.tenant_id())
        .bind(name)
        .fetch_optional(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(__rls_out)
}

/// Resolve a UUID or an exact name, preferring a matching UUID in this tenant.
pub async fn get_agent_by_identifier(
    pool: &PgPool,
    scope: TenantScope,
    identifier: &str,
) -> sqlx::Result<Option<AgentRow>> {
    let mut tx = scoped_tx(pool, scope).await?;
    let agent = sqlx::query_as(
        "select * from agents where tenant_id = $1 and (id = $2 or name = $3)
         order by (id = $2) desc nulls last limit 1",
    )
    .bind(scope.tenant_id())
    .bind(Uuid::parse_str(identifier).ok())
    .bind(identifier)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(agent)
}

/// Appends a new immutable revision (rev = max+1). Editing an agent is
/// always an append — never an update — by construction.
/// `capability_bundles` is the §17 #7 pin list (BundleRef json array): exact
/// versions resolved at attach time, never floating.
#[allow(clippy::too_many_arguments)]
pub async fn append_agent_revision(
    pool: &PgPool,
    scope: TenantScope,
    agent_id: Uuid,
    harness: &str,
    runner_image: &str,
    model: &str,
    system_prompt: Option<&str>,
    policy_id: Uuid,
    budgets: &Value,
    default_workspace: Option<&Value>,
    capability_bundles: &Value,
    connection_requirements: &Value,
    network: Option<&Value>,
) -> sqlx::Result<AgentRevisionRow> {
    let mut tx = scoped_tx(pool, scope).await?;
    let __rls_out = append_agent_revision_tx(
        &mut tx,
        scope.tenant_id(),
        agent_id,
        harness,
        runner_image,
        model,
        system_prompt,
        policy_id,
        budgets,
        default_workspace,
        capability_bundles,
        connection_requirements,
        network,
    )
    .await?;
    tx.commit().await?;
    Ok(__rls_out)
}

/// [`append_agent_revision`] inside a caller-owned transaction (the recipes
/// deploy engine's atomic stamp).
#[allow(clippy::too_many_arguments)]
pub async fn append_agent_revision_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant_id: Uuid,
    agent_id: Uuid,
    harness: &str,
    runner_image: &str,
    model: &str,
    system_prompt: Option<&str>,
    policy_id: Uuid,
    budgets: &Value,
    default_workspace: Option<&Value>,
    capability_bundles: &Value,
    connection_requirements: &Value,
    network: Option<&Value>,
) -> sqlx::Result<AgentRevisionRow> {
    let head = lock_agent_revision_head_tx(tx, tenant_id, agent_id).await?;
    insert_agent_revision_tx(
        tx,
        tenant_id,
        agent_id,
        head,
        NewAgentRevision {
            harness,
            runner_image,
            model,
            reasoning_effort: None,
            system_prompt,
            policy_id,
            budgets,
            default_workspace,
            capability_bundles,
            connection_requirements,
            network,
        },
    )
    .await
}

pub enum AppendAgentRevision {
    Appended(Box<AgentRevisionRow>),
    Stale { head: i32 },
}

/// Append only if the current head still matches the revision the edit uses.
pub async fn append_agent_revision_if_current(
    pool: &PgPool,
    scope: TenantScope,
    agent_id: Uuid,
    base_rev: i32,
    revision: NewAgentRevision<'_>,
) -> sqlx::Result<AppendAgentRevision> {
    let mut tx = scoped_tx(pool, scope).await?;
    let tenant_id = scope.tenant_id();
    let head = lock_agent_revision_head_tx(&mut tx, tenant_id, agent_id).await?;
    if head != base_rev {
        tx.rollback().await?;
        return Ok(AppendAgentRevision::Stale { head });
    }
    let revision = insert_agent_revision_tx(&mut tx, tenant_id, agent_id, head, revision).await?;
    tx.commit().await?;
    Ok(AppendAgentRevision::Appended(Box::new(revision)))
}

async fn lock_agent_revision_head_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant_id: Uuid,
    agent_id: Uuid,
) -> sqlx::Result<i32> {
    // Serialize writers on the parent. Read the head in a separate statement
    // so the READ COMMITTED snapshot sees the writer that released the lock.
    sqlx::query_scalar::<_, Uuid>(
        "select id from agents where id = $1 and tenant_id = $2 for no key update",
    )
    .bind(agent_id)
    .bind(tenant_id)
    .fetch_one(&mut **tx)
    .await?;
    sqlx::query_scalar("select coalesce(max(rev), 0) from agent_revisions where agent_id = $1")
        .bind(agent_id)
        .fetch_one(&mut **tx)
        .await
}

async fn insert_agent_revision_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant_id: Uuid,
    agent_id: Uuid,
    head: i32,
    input: NewAgentRevision<'_>,
) -> sqlx::Result<AgentRevisionRow> {
    // Both the parent agent and policy must belong to the tenant since
    // agent_revisions itself carries no tenant column.
    sqlx::query_as(
        "insert into agent_revisions
           (id, agent_id, rev, harness, runner_image, model, system_prompt, policy_id, budgets,
            default_workspace, capability_bundles, connection_requirements, network, reasoning_effort)
         select $1, $2, $3::integer + 1, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $15
         where exists (select 1 from agents a where a.id = $2 and a.tenant_id = $14)
           and exists (select 1 from policies p where p.id = $8 and p.tenant_id = $14)
         returning *",
    )
    .bind(Uuid::now_v7())
    .bind(agent_id)
    .bind(head)
    .bind(input.harness)
    .bind(input.runner_image)
    .bind(input.model)
    .bind(input.system_prompt)
    .bind(input.policy_id)
    .bind(input.budgets)
    .bind(input.default_workspace)
    .bind(input.capability_bundles)
    .bind(input.connection_requirements)
    .bind(input.network)
    .bind(tenant_id)
    .bind(input.reasoning_effort)
    .fetch_one(&mut **tx)
    .await
}

pub async fn latest_revision(
    pool: &PgPool,
    scope: TenantScope,
    agent_id: Uuid,
) -> sqlx::Result<Option<AgentRevisionRow>> {
    let mut tx = scoped_tx(pool, scope).await?;

    let __rls_out = sqlx::query_as(
        "select r.* from agent_revisions r
         join agents a on a.id = r.agent_id
         where r.agent_id = $1 and a.tenant_id = $2
         order by r.rev desc limit 1",
    )
    .bind(agent_id)
    .bind(scope.tenant_id())
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(__rls_out)
}

pub async fn list_revisions(
    pool: &PgPool,
    scope: TenantScope,
    agent_id: Uuid,
) -> sqlx::Result<Vec<AgentRevisionRow>> {
    let mut tx = scoped_tx(pool, scope).await?;

    let __rls_out = sqlx::query_as(
        "select r.* from agent_revisions r
         join agents a on a.id = r.agent_id
         where r.agent_id = $1 and a.tenant_id = $2
         order by r.rev desc",
    )
    .bind(agent_id)
    .bind(scope.tenant_id())
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(__rls_out)
}

pub async fn get_revision(
    pool: &PgPool,
    scope: TenantScope,
    id: Uuid,
) -> sqlx::Result<Option<AgentRevisionRow>> {
    let mut tx = scoped_tx(pool, scope).await?;

    let __rls_out = sqlx::query_as(
        "select r.* from agent_revisions r
         join agents a on a.id = r.agent_id
         where r.id = $1 and a.tenant_id = $2",
    )
    .bind(id)
    .bind(scope.tenant_id())
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(__rls_out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct AgentFixture {
        pool: PgPool,
        scope: TenantScope,
        policy_id: Uuid,
        empty: Value,
        budgets: Value,
    }

    impl AgentFixture {
        async fn connect() -> Option<Self> {
            let Ok(url) = std::env::var("DATABASE_URL") else {
                eprintln!("skipping: DATABASE_URL not set");
                return None;
            };
            let pool = crate::pool::test_connect(&url).await.expect("connect");
            let slug = format!("agent-test-{}", Uuid::now_v7().simple());
            let tenant = crate::identity::create_org(&pool, &slug, None)
                .await
                .unwrap();
            let scope = TenantScope::assume(tenant.id);
            let (policy, _) = crate::seed_policy_if_absent(
                &pool,
                scope,
                "default",
                "name: default",
                &json!({"name": "default"}),
            )
            .await
            .unwrap();
            Some(Self {
                pool,
                scope,
                policy_id: policy.id,
                empty: json!([]),
                budgets: json!({}),
            })
        }

        fn revision<'a>(&'a self, prompt: &'a str) -> NewAgentRevision<'a> {
            NewAgentRevision {
                harness: "claude-agent-sdk",
                runner_image: "image",
                model: "claude-haiku-4-5",
                reasoning_effort: None,
                system_prompt: Some(prompt),
                policy_id: self.policy_id,
                budgets: &self.budgets,
                default_workspace: None,
                capability_bundles: &self.empty,
                connection_requirements: &self.empty,
                network: None,
            }
        }

        async fn cleanup(self) {
            let tenant_id = self.scope.tenant_id();
            for sql in [
                "delete from agents where tenant_id = $1",
                "delete from policies where tenant_id = $1",
                "delete from tenants where id = $1",
            ] {
                sqlx::query(sql)
                    .bind(tenant_id)
                    .execute(&self.pool)
                    .await
                    .unwrap();
            }
        }
    }

    #[tokio::test]
    async fn effort_belongs_to_one_immutable_revision() {
        let Some(f) = AgentFixture::connect().await else {
            return;
        };
        let mut first = f.revision("review");
        first.model = "claude-sonnet-4-6";
        first.reasoning_effort = Some("high");
        let (agent, original) = register_agent(&f.pool, f.scope, "reviewer", None, first)
            .await
            .unwrap()
            .unwrap();
        let mut second = f.revision("review");
        second.model = "claude-sonnet-4-6";
        append_agent_revision_if_current(&f.pool, f.scope, agent.id, original.rev, second)
            .await
            .unwrap();
        let rows = list_revisions(&f.pool, f.scope, agent.id).await.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].reasoning_effort, None);
        assert_eq!(rows[1].reasoning_effort.as_deref(), Some("high"));
        f.cleanup().await;
    }

    #[tokio::test]
    async fn agent_registration_is_atomic_and_insert_only() {
        let Some(f) = AgentFixture::connect().await else {
            return;
        };
        let mut invalid = f.revision("invalid instructions");
        invalid.policy_id = Uuid::now_v7();
        let failed = register_agent(&f.pool, f.scope, "reviewer", Some("invalid"), invalid).await;
        assert!(matches!(failed, Err(sqlx::Error::RowNotFound)));
        assert!(list_agents(&f.pool, f.scope, None, 0)
            .await
            .unwrap()
            .is_empty());
        assert!(get_agent_by_identifier(&f.pool, f.scope, "reviewer")
            .await
            .unwrap()
            .is_none());

        let (left, right) = tokio::join!(
            register_agent(
                &f.pool,
                f.scope,
                "reviewer",
                Some("left"),
                f.revision("left")
            ),
            register_agent(
                &f.pool,
                f.scope,
                "reviewer",
                Some("right"),
                f.revision("right")
            ),
        );
        let (agent, revision) = match (left.unwrap(), right.unwrap()) {
            (Some(created), None) | (None, Some(created)) => created,
            _ => panic!("two simultaneous registrations must yield exactly one identity"),
        };
        assert_eq!(revision.rev, 1);
        assert_eq!(revision.system_prompt, agent.description);

        let mut invalid = f.revision("invalid retry");
        invalid.policy_id = Uuid::now_v7();
        assert!(
            register_agent(&f.pool, f.scope, "reviewer", Some("invalid retry"), invalid)
                .await
                .unwrap()
                .is_none()
        );
        let listed = list_agents(&f.pool, f.scope, None, 0).await.unwrap();
        let history = list_revisions(&f.pool, f.scope, agent.id).await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, agent.id);
        assert_eq!(listed[0].description, agent.description);
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].id, revision.id);
        f.cleanup().await;
    }

    #[tokio::test]
    async fn agent_revision_compare_and_append_is_atomic() {
        let Some(f) = AgentFixture::connect().await else {
            return;
        };
        let (agent, initial) =
            register_agent(&f.pool, f.scope, "reviewer", None, f.revision("initial"))
                .await
                .unwrap()
                .unwrap();
        let (left, middle, right) = tokio::join!(
            append_agent_revision_if_current(&f.pool, f.scope, agent.id, 1, f.revision("left")),
            append_agent_revision_if_current(&f.pool, f.scope, agent.id, 1, f.revision("middle")),
            append_agent_revision_if_current(&f.pool, f.scope, agent.id, 1, f.revision("right")),
        );
        let mut added = Vec::new();
        let mut stale_count = 0;
        for result in [left, middle, right] {
            match result.unwrap() {
                AppendAgentRevision::Appended(revision) => added.push(revision),
                AppendAgentRevision::Stale { head: 2 } => stale_count += 1,
                AppendAgentRevision::Stale { head } => panic!("unexpected current revision {head}"),
            }
        }
        assert_eq!(added.len(), 1);
        assert_eq!(stale_count, 2);
        assert!(matches!(
            append_agent_revision_if_current(&f.pool, f.scope, agent.id, 3, f.revision("future"))
                .await
                .unwrap(),
            AppendAgentRevision::Stale { head: 2 }
        ));
        let history = list_revisions(&f.pool, f.scope, agent.id).await.unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!((history[0].rev, history[0].id), (2, added[0].id));
        assert_eq!((history[1].rev, history[1].id), (1, initial.id));
        f.cleanup().await;
    }

    #[tokio::test]
    async fn agent_identifier_and_pagination_are_tenant_scoped() {
        let Some(f) = AgentFixture::connect().await else {
            return;
        };
        let foreign = AgentFixture::connect().await.unwrap();
        let name = "  Étude 東京  ";
        let agent = create_agent(&f.pool, f.scope, name, None).await.unwrap();
        let foreign_agent = create_agent(&foreign.pool, foreign.scope, name, None)
            .await
            .unwrap();
        let uuid_name = foreign_agent.id.to_string();
        let uuid_named_agent = create_agent(&f.pool, f.scope, &uuid_name, None)
            .await
            .unwrap();
        for (identifier, expected) in [
            (name.to_owned(), agent.id),
            (agent.id.to_string(), agent.id),
            (uuid_name, uuid_named_agent.id),
        ] {
            let picked = get_agent_by_identifier(&f.pool, f.scope, &identifier)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(picked.id, expected);
        }
        assert!(
            get_agent_by_identifier(&f.pool, foreign.scope, &agent.id.to_string())
                .await
                .unwrap()
                .is_none()
        );

        let all = list_agents(&f.pool, f.scope, None, 0).await.unwrap();
        assert_eq!(all.len(), 2);
        assert_ne!(all[0].id, all[1].id);
        for (offset, expected) in [0, 1].into_iter().zip(&all) {
            let page = list_agents(&f.pool, f.scope, Some(1), offset)
                .await
                .unwrap();
            assert_eq!(page.len(), 1);
            assert_eq!(page[0].id, expected.id);
        }
        assert!(list_agents(&f.pool, f.scope, Some(0), 0)
            .await
            .unwrap()
            .is_empty());
        assert!(list_agents(&f.pool, f.scope, Some(1), 2)
            .await
            .unwrap()
            .is_empty());
        f.cleanup().await;
        foreign.cleanup().await;
    }
}
