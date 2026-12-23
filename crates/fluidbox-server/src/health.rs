use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use axum::extract::State;
use axum::Json;
use serde_json::{json, Value};
use std::time::Duration;

const PROBE_LIMIT: Duration = Duration::from_secs(3);

pub async fn live() -> Json<Value> {
    Json(json!({"status": "ok"}))
}

fn unavailable(dependency: &str) -> ApiError {
    ApiError::ServiceUnavailable(format!("{dependency} unavailable"))
}

async fn check_database(pool: &sqlx::PgPool) -> ApiResult<()> {
    sqlx::query("select 1")
        .execute(pool)
        .await
        .map_err(|_| unavailable("database"))?;
    Ok(())
}

pub async fn ready(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    // Finish before the ingress probe timeout, including pool acquisition.
    // Only the database gates readiness. Every replica shares one provider,
    // so failing on it would remove all of them from the Service at once.
    // Runners reach their heartbeats and model calls through that Service, so
    // a short Docker or apiserver outage would kill healthy runs.
    let (database, provider) = tokio::join!(
        tokio::time::timeout(PROBE_LIMIT, check_database(&state.pool)),
        tokio::time::timeout(PROBE_LIMIT, state.provider.healthcheck()),
    );
    database.map_err(|_| unavailable("database"))??;
    Ok(Json(json!({
        "status": "ready",
        "db": true,
        "provider": state.provider.runtime_name(),
        "provider_ok": matches!(provider, Ok(Ok(()))),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{http::StatusCode, response::IntoResponse};

    #[tokio::test]
    async fn closed_database_disables_readiness_but_not_liveness() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://localhost/unused")
            .unwrap();
        pool.close().await;
        let error = check_database(&pool).await.unwrap_err();
        assert_eq!(
            error.into_response().status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(live().await.into_response().status(), StatusCode::OK);
    }
}
