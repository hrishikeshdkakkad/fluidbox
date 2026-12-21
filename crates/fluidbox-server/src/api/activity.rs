use super::*;
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
pub struct ListQuery {
    #[serde(default = "default_limit")]
    limit: i64,
    #[serde(default)]
    offset: i64,
    #[serde(default)]
    compact: bool,
    #[serde(default)]
    q: String,
    known_version: Option<String>,
}

impl ListQuery {
    fn validate(&self) -> ApiResult<()> {
        if self.limit < 0 || self.offset < 0 {
            return Err(ApiError::BadRequest(
                "limit and offset must be nonnegative".into(),
            ));
        }
        if !self.compact && (self.offset != 0 || !self.q.is_empty() || self.known_version.is_some())
        {
            return Err(ApiError::BadRequest(
                "offset, q and known_version require compact=true".into(),
            ));
        }
        if self.compact && self.limit > 500 {
            return Err(ApiError::BadRequest(
                "compact limit must be at most 500".into(),
            ));
        }
        Ok(())
    }
}

fn compact_response(
    mut rows: Vec<Value>,
    limit: usize,
    known: Option<&str>,
) -> ApiResult<Json<Value>> {
    let has_more = rows.len() > limit;
    rows.truncate(limit);
    let version = hex::encode(Sha256::digest(serde_json::to_vec(&(&rows, has_more))?));
    if known == Some(&version) {
        return Ok(Json(json!({"unchanged": true, "version": version})));
    }
    Ok(Json(
        json!({"sessions": rows, "has_more": has_more, "version": version}),
    ))
}

pub async fn list_sessions(
    principal: Principal,
    State(state): State<AppState>,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<Value>> {
    q.validate()?;
    let scope = principal.scope();
    // Keep the same visibility predicate for compact search and the full API.
    let invoked_by = if rbac::can_read_all_runs(&principal) {
        None
    } else {
        Some(principal.user_id().unwrap_or_else(Uuid::nil))
    };
    if q.compact {
        let rows = fluidbox_db::activity_page(
            &state.pool,
            scope,
            invoked_by,
            q.q.trim(),
            q.limit + 1,
            q.offset,
        )
        .await?;
        return compact_response(rows, q.limit as usize, q.known_version.as_deref());
    }
    let sessions = fluidbox_db::list_sessions(&state.pool, scope, invoked_by, q.limit).await?;
    Ok(Json(json!({ "sessions": sessions })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_limits_before_sql() {
        for bad in [
            json!({"limit":-1}),
            json!({"compact":true,"offset":-1}),
            json!({"compact":true,"limit":501}),
        ] {
            assert!(matches!(
                serde_json::from_value::<ListQuery>(bad).unwrap().validate(),
                Err(ApiError::BadRequest(_))
            ));
        }
        assert!(serde_json::from_value::<ListQuery>(json!({"limit":0}))
            .unwrap()
            .validate()
            .is_ok());
    }

    #[test]
    fn conditional_activity_checks_content_and_page_boundary() {
        let rows = vec![json!({"task":"first"}), json!({"task":"more"})];
        let Json(first) = compact_response(rows.clone(), 1, None).unwrap();
        let known = first["version"].as_str();
        assert_eq!(first["sessions"].as_array().unwrap().len(), 1);
        assert_eq!(first["has_more"], true);
        let Json(same) = compact_response(rows.clone(), 1, known).unwrap();
        assert_eq!(same["unchanged"], true);
        assert!(same.get("sessions").is_none());
        let Json(last) = compact_response(rows[..1].to_vec(), 1, known).unwrap();
        assert_eq!(last["has_more"], false);
        let Json(changed) =
            compact_response(vec![json!({"task":"edited"}), rows[1].clone()], 1, known).unwrap();
        assert_ne!(changed["version"], first["version"]);
    }
}
