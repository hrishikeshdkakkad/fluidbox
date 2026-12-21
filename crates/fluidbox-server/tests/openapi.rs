//! Regression tests for the published HTTP surface and selected wire shapes.

use fluidbox_core::schema_guard::{validate_args, SchemaDialect};
use serde_json::{json, Value};
use std::collections::BTreeSet;

const METHODS: &[&str] = &[
    "get", "put", "post", "delete", "options", "head", "patch", "trace",
];
const ENTRYPOINT: &str = include_str!("../src/main.rs");
const SPEC: &str = include_str!("../../../docs/api/openapi.yaml");

fn route_operations(source: &str, prefix: &str) -> BTreeSet<(String, String)> {
    let source = source.split_whitespace().collect::<String>();
    let mut operations = BTreeSet::new();
    for route in source.split(".route(\"").skip(1) {
        let (path, registration) = route.split_once("\",").expect("literal route path");
        let mut depth = 1;
        let end = registration
            .char_indices()
            .find_map(|(index, ch)| {
                depth += match ch {
                    '(' => 1,
                    ')' => -1,
                    _ => 0,
                };
                (depth == 0).then_some(index)
            })
            .expect("closed route registration");
        let handlers = &registration[..end];
        let path = format!("{prefix}{}", path.replace("{*", "{"));
        let mut found = false;
        for method in METHODS {
            if handlers.starts_with(&format!("{method}("))
                || handlers.contains(&format!(".{method}("))
            {
                found = true;
                assert!(
                    operations.insert((path.clone(), method.to_string())),
                    "duplicate {method} {path}"
                );
            }
        }
        assert!(found, "identify the method registered for {path}");
    }
    operations
}

fn parse_spec() -> Value {
    serde_yaml::from_str(SPEC).expect("OpenAPI parses as YAML")
}

#[test]
fn every_explicit_http_route_has_one_published_operation() {
    let (_, rest) = ENTRYPOINT.split_once("let public = Router::new()").unwrap();
    let (public, rest) = rest.split_once("let internal = Router::new()").unwrap();
    let (internal, rest) = rest.split_once("let public_app = bounded(").unwrap();
    let (root, _) = rest.split_once("#[cfg(test)]").unwrap();
    let mut registered = route_operations(public, "/v1");
    registered.extend(route_operations(internal, "/internal"));
    registered.extend(route_operations(root, ""));

    let spec = parse_spec();
    let mut published = BTreeSet::new();
    let mut operation_ids = BTreeSet::new();
    for (path, methods) in spec["paths"].as_object().unwrap() {
        for method in METHODS {
            if let Some(operation) = methods.get(*method) {
                published.insert((path.clone(), method.to_string()));
                let id = operation["operationId"].as_str().expect("operationId");
                assert!(operation_ids.insert(id), "duplicate operationId {id}");
            }
        }
    }
    let missing: Vec<_> = registered.difference(&published).collect();
    let obsolete: Vec<_> = published.difference(&registered).collect();
    assert!(
        missing.is_empty() && obsolete.is_empty(),
        "undocumented: {missing:?}, unregistered: {obsolete:?}"
    );
}

fn response_schema<'a>(spec: &'a Value, path: &str, method: &str, status: &str) -> &'a Value {
    let mut response = &spec["paths"][path][method]["responses"][status];
    if let Some(reference) = response["$ref"].as_str() {
        response = spec
            .pointer(reference.strip_prefix('#').unwrap())
            .expect("response reference");
    }
    let schema = &response["content"]["application/json"]["schema"];
    assert!(
        schema.is_object(),
        "missing JSON response schema for {method} {path} {status}"
    );
    schema
}

#[test]
fn observed_run_approval_policy_and_identity_shapes_match_json_schemas() {
    let spec = parse_spec();
    let id = "019adce3-f43c-793b-90d4-10ec7ec18e16";
    let timestamp = "2026-12-20T00:00:00Z";
    let cases = [
        (
            "/v1/sessions",
            "post",
            "200",
            json!({"session": {"id": id, "status": "queued"}}),
        ),
        (
            "/v1/sessions",
            "post",
            "429",
            json!({"error": "at capacity: the run queue is full; retry after 30s"}),
        ),
        (
            "/v1/sessions",
            "get",
            "200",
            json!({"unchanged": true, "version": "1234"}),
        ),
        (
            "/v1/triggers/{id}/invoke",
            "post",
            "200",
            json!({"session_id": id, "status": "completed", "replay": true, "poll_url": format!("/v1/triggers/{id}/runs/{id}")}),
        ),
        (
            "/v1/triggers/{id}/invoke",
            "post",
            "422",
            json!({"error": "Idempotency-Key was already used with a different request body"}),
        ),
        (
            "/v1/approvals/{id}/decision",
            "post",
            "200",
            json!({"approval": {"id": id, "session_id": id, "tool_call_id": "call-1", "tool": "Write", "status": "approved_once", "requested_at": timestamp, "decided_at": timestamp, "decided_by": "operator"}}),
        ),
        (
            "/v1/approvals/{id}/decision",
            "post",
            "409",
            json!({"error": "approval is not pending"}),
        ),
        (
            "/v1/policies/validate",
            "post",
            "200",
            json!({"valid": true}),
        ),
        (
            "/v1/policies/validate",
            "post",
            "422",
            json!({"error": "unknown policy field"}),
        ),
        (
            "/v1/policies/preview",
            "post",
            "200",
            json!({"content": {}, "autonomy_summary": {}, "defaults": {}, "budgets": {}, "approvals": {}, "egress": {}, "matrix": [{"tool": "Write", "group": "filesystem", "server": null, "status": {"status": "conditional", "action": "allow", "rule": 2, "constraints": {}}}]}),
        ),
        (
            "/v1/policies/{name}",
            "delete",
            "200",
            json!({"deleted": {"id": id, "name": "example"}}),
        ),
        (
            "/v1/auth/tokens",
            "post",
            "200",
            json!({"token": "synthetic", "pat": {"id": id, "tenant_id": id, "membership_id": id, "user_id": id, "name": "test", "display_prefix": "fbx_pat_1234", "created_at": timestamp, "expires_at": timestamp, "last_used_at": null, "revoked_at": null}}),
        ),
        (
            "/v1/auth/tokens/{id}",
            "delete",
            "403",
            json!({"error": "use a browser session"}),
        ),
        (
            "/v1/admin/orgs/{slug}/members/{membership_id}/roles",
            "post",
            "200",
            json!({"membership": {"id": id, "tenant_id": id, "user_id": id, "roles": ["member", "approver"], "status": "active", "created_at": timestamp, "updated_at": timestamp, "deactivated_at": null}}),
        ),
    ];
    for (path, method, status, body) in cases {
        let response = response_schema(&spec, path, method, status);
        let schema = json!({
            "$ref": "#/$defs/response",
            "$defs": {"response": response},
            "components": {"schemas": spec["components"]["schemas"]},
        });
        validate_args(&schema, &body, SchemaDialect::Draft2020_12)
            .unwrap_or_else(|e| panic!("{method} {path} {status}: {:?}", e.pointers));
    }

    let retry_after = &spec["components"]["responses"]["RunCapacity"]["headers"]["Retry-After"];
    assert!(retry_after.is_object());
    let token_auth = &spec["paths"]["/v1/auth/tokens"]["get"]["security"];
    assert!(token_auth
        .as_array()
        .unwrap()
        .iter()
        .any(|auth| auth.get("pat").is_some()));
}

#[test]
fn published_weekday_example_runs_monday_through_friday_in_london() {
    use fluidbox_core::schedule::CronSchedule;

    let spec = parse_spec();
    let schedule = &spec["paths"]["/v1/triggers"]["post"]["requestBody"]["content"]
        ["application/json"]["examples"]["schedule"]["value"]["schedule"];
    let cron = schedule["cron"].as_str().unwrap();
    let zone = schedule["timezone"].as_str().unwrap();
    let schema = &spec["components"]["schemas"]["ScheduleInput"]["properties"]["cron"];
    assert_eq!(schema["examples"][0], cron);
    assert_eq!(zone, "Europe/London");
    let schedule = CronSchedule::parse(cron, zone).unwrap();
    // The UK enters summer time on Sunday 29 March 2026. Check both the
    // weekday range and the local hour on the other side of that weekend.
    let mut after = "2026-03-26T09:00:00Z".parse().unwrap();
    for expected in [
        "2026-03-27T09:00:00Z",
        "2026-03-30T08:00:00Z",
        "2026-03-31T08:00:00Z",
        "2026-04-01T08:00:00Z",
        "2026-04-02T08:00:00Z",
        "2026-04-03T08:00:00Z",
        "2026-04-06T08:00:00Z",
    ] {
        after = schedule.next_fire_after(after).unwrap();
        assert_eq!(
            after,
            expected.parse::<chrono::DateTime<chrono::Utc>>().unwrap()
        );
    }
}

#[test]
fn checkout_mode_documents_the_boundary_between_intent_and_enforcement() {
    let spec = parse_spec();
    let checkout = &spec["components"]["schemas"]["CheckoutMode"];
    let description = checkout["description"].as_str().unwrap();
    assert!(description.contains("read_only"));
    assert!(description.contains("writable"));
    assert!(description.contains("trust_tier"));
    assert_eq!(checkout["default"], "writable_copy");
}
