use super::{resolve_named_mcp, ConnectionRequirement};
use crate::error::ApiError;
use fluidbox_core::{
    capability::{validate_requirements, BindingMode},
    recipe::RenderedRecipe,
};
use fluidbox_db::{
    recipes::ticket_connection::{legacy_ticket_connections, TICKET_INVESTIGATOR_RECIPE_ID},
    recipes::RecipeVersionRow,
    AgentRevisionRow, TenantScope,
};
use serde_json::{Map, Value};
use sqlx::PgPool;

pub(crate) async fn load_requirements(
    pool: &PgPool,
    scope: TenantScope,
    rev: &AgentRevisionRow,
) -> Result<Vec<ConnectionRequirement>, ApiError> {
    let mut requirements = stored_requirements(rev)?;
    validate_requirements(&requirements).map_err(|e| {
        ApiError::UnprocessableEntity(format!("invalid stored connection requirements: {e}"))
    })?;

    if let Some(tickets) = requirements.iter_mut().find(|req| legacy_slot(req)) {
        let selections =
            legacy_ticket_connections(pool, scope, rev.agent_id, rev.rev, &tickets.connector.url)
                .await?;
        if !selections.is_empty() {
            tickets.organization_connection_id = Some(match &selections[..] {
                [Some(id)] => id.parse().map_err(|_| invalid_legacy_binding())?,
                _ => return Err(invalid_legacy_binding()),
            });
        }
    }
    Ok(requirements)
}

fn stored_requirements(rev: &AgentRevisionRow) -> Result<Vec<ConnectionRequirement>, ApiError> {
    serde_json::from_value(rev.connection_requirements.clone())
        .map_err(|e| ApiError::Internal(format!("bad stored connection requirements: {e}")))
}

fn legacy_slot(req: &ConnectionRequirement) -> bool {
    req.slot == "tickets"
        && req.binding_mode == BindingMode::Organization
        && req.organization_connection_id.is_none()
}

/// Stamp an inherited legacy selection on an append, so independent edits
/// no longer have to reconstruct it and the pin survives an instance upgrade.
pub(crate) async fn inherit_revision_requirements(
    pool: &PgPool,
    scope: TenantScope,
    previous: Option<&AgentRevisionRow>,
    input: Option<Vec<ConnectionRequirement>>,
) -> Result<Vec<ConnectionRequirement>, ApiError> {
    let Some(previous) = previous else {
        return Ok(input.unwrap_or_default());
    };
    let Some(mut input) = input else {
        return load_requirements(pool, scope, previous).await;
    };
    if let Some(tickets) = input.iter_mut().find(|req| legacy_slot(req)) {
        let unchanged_legacy = stored_requirements(previous)?
            .iter()
            .any(|req| legacy_slot(req) && req.connector.url == tickets.connector.url);
        if unchanged_legacy {
            let inherited = load_requirements(pool, scope, previous).await?;
            tickets.organization_connection_id = inherited
                .iter()
                .find(|req| req.slot == "tickets")
                .and_then(|req| req.organization_connection_id);
        }
    }
    Ok(input)
}

fn invalid_legacy_binding() -> ApiError {
    ApiError::Internal("invalid stored Ticket Investigator connection selection".into())
}

/// Explicit v1 deploys and duplicates still use their original template.
/// Carry the selected identity into new revisions without mutating v1.
pub(crate) fn pin_legacy_recipe_connection(
    version: &RecipeVersionRow,
    effective_params: &Map<String, Value>,
    rendered: &mut RenderedRecipe,
) -> Result<(), ApiError> {
    if version.recipe_id != TICKET_INVESTIGATOR_RECIPE_ID || version.version != 1 {
        return Ok(());
    }
    let tickets = rendered
        .agents
        .iter_mut()
        .find(|agent| agent.slot == "investigator")
        .and_then(|agent| agent.connection_requirements.as_array_mut())
        .and_then(|requirements| {
            requirements.iter_mut().find_map(|req| {
                let req = req.as_object_mut()?;
                (req.get("slot")?.as_str()? == "tickets").then_some(req)
            })
        })
        .ok_or_else(invalid_legacy_binding)?;
    let id = effective_params
        .get("tickets_connection")
        .cloned()
        .ok_or_else(invalid_legacy_binding)?;
    tickets.insert("organization_connection_id".into(), id);
    Ok(())
}

pub(crate) async fn validate_recipe_connections(
    pool: &PgPool,
    scope: TenantScope,
    requirements: &[ConnectionRequirement],
) -> Result<(), ApiError> {
    for req in requirements {
        if let Some(cid) = req.organization_connection_id {
            // Deployment has standing organization authority. Call the same
            // resolver dispatch uses so a personal or stale grant fails early.
            resolve_named_mcp(pool, scope, None, req, cid)
                .await
                .map_err(|err| match err {
                    ApiError::BadRequest(message) => ApiError::UnprocessableEntity(message),
                    other => other,
                })?;
        }
    }
    Ok(())
}
