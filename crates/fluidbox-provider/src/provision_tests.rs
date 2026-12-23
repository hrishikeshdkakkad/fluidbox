//! Real bollard requests to a loopback-only Docker protocol fixture.
use super::*;
use axum::{
    http::{Method, StatusCode, Uri},
    Json, Router,
};
use fluidbox_core::traits::SandboxTokens;
use serde_json::json;
use std::sync::{Arc, Mutex};

#[test]
fn explicit_host_never_falls_back_or_downgrades_tls() {
    assert!(explicit_client("unsupported://daemon", false).is_err());
    assert!(explicit_client("tcp://127.0.0.1:12345", true).is_err());
}

async fn failed_attempt(existing: bool, start: bool) -> Vec<String> {
    cleanup_attempt(existing, start, 0).await
}

async fn cleanup_attempt(existing: bool, start: bool, failed_deletes: usize) -> Vec<String> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = format!("tcp://{}", listener.local_addr().unwrap());
    let deleted = Arc::new(Mutex::new(Vec::new()));
    let seen = deleted.clone();
    let app = Router::new().fallback(move |method: Method, uri: Uri| {
        let seen = seen.clone();
        async move {
            // bollard may prepend the negotiated API version to the path.
            let path = uri.path();
            if method == Method::DELETE {
                let id = path.rsplit('/').next().unwrap();
                let mut calls = seen.lock().unwrap();
                calls.push(id.to_owned());
                if calls.iter().filter(|entry| *entry == id).count() <= failed_deletes {
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(json!({"message":"busy"})),
                    );
                }
                return (StatusCode::NO_CONTENT, Json(json!(null)));
            }
            if path.ends_with("/networks/create") {
                if existing {
                    return (
                        StatusCode::CONFLICT,
                        Json(json!({"message":"network already exists"})),
                    );
                }
                return (
                    StatusCode::CREATED,
                    Json(json!({"Id":"owned-network","Warning":""})),
                );
            }
            if path.ends_with("/containers/create") {
                if start {
                    return (
                        StatusCode::CREATED,
                        Json(json!({"Id":"owned-container","Warnings":[]})),
                    );
                }
                return (
                    StatusCode::NOT_FOUND,
                    Json(json!({"message":"missing runner image"})),
                );
            }
            assert!(path.ends_with("/containers/owned-container/start"));
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"message":"runner start failed"})),
            )
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let provider = DockerProvider {
        docker: explicit_client(&host, false).unwrap(),
        endpoint: endpoint::resolve_with(Some(&host), None, None, &|_| None),
        data_dir: PathBuf::new(),
        scope: "fixture".into(),
    };
    let spec = SandboxSpec {
        session_id: Uuid::nil(),
        image: "fixture".into(),
        env: vec![],
        tokens: SandboxTokens {
            control: String::new(),
            tool: String::new(),
            llm: String::new(),
            workspace: String::new(),
        },
        workspace_host_dir: None,
        workspace_archive: None,
        active_deadline_secs: None,
        network: NetworkMode::Hardened,
        network_grant: None,
        network_admission: None,
    };
    let reason = provider.provision(&spec).await.unwrap_err().to_string();
    server.abort();
    assert!(
        reason.contains(if start {
            "runner start failed"
        } else {
            "missing runner image"
        }),
        "{reason}"
    );
    let result = deleted.lock().unwrap().clone();
    result
}

#[tokio::test]
async fn failed_create_releases_only_the_new_bridge() {
    assert_eq!(failed_attempt(false, false).await, ["owned-network"]);
    assert!(failed_attempt(true, false).await.is_empty());
}

#[tokio::test]
async fn failed_start_releases_container_before_owned_bridge() {
    assert_eq!(
        failed_attempt(false, true).await,
        ["owned-container", "owned-network"]
    );
    assert_eq!(failed_attempt(true, true).await, ["owned-container"]);
}

#[tokio::test]
async fn rollback_retries_a_transient_delete_and_bounds_persistent_failures() {
    // Both paths must preserve the original missing-image/start diagnostic.
    assert_eq!(
        cleanup_attempt(false, true, 1).await,
        [
            "owned-container",
            "owned-container",
            "owned-network",
            "owned-network"
        ]
    );
    assert_eq!(
        cleanup_attempt(false, false, usize::MAX).await,
        ["owned-network", "owned-network"]
    );
    assert!(cleanup_attempt(true, false, 1).await.is_empty());
}

#[tokio::test]
async fn orphan_cleanup_removes_only_the_matching_session_bridge() {
    let sid = Uuid::nil();
    let expected = format!("fluidbox-net-{sid}");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = format!("tcp://{}", listener.local_addr().unwrap());
    let entries = json!([
        {"Id":"missing", "Labels":sandbox_labels("fixture", sid)},
        {"Id":"unrelated", "Labels":sandbox_labels("fixture", sid),
         "NetworkSettings":{"Networks":{"shared":{}}}},
        {"Id":"owned", "Labels":sandbox_labels("fixture", sid),
         "NetworkSettings":{"Networks":{"shared":{}, (expected.clone()):{}}}}
    ]);
    let removed = Arc::new(Mutex::new(Vec::new()));
    let seen = removed.clone();
    let app = Router::new().fallback(move |method: Method, uri: Uri| {
        let seen = seen.clone();
        let entries = entries.clone();
        async move {
            if method == Method::GET {
                assert!(uri.path().ends_with("/containers/json"));
                return (StatusCode::OK, Json(entries));
            }
            assert_eq!(method, Method::DELETE);
            if let Some((_, network)) = uri.path().split_once("/networks/") {
                seen.lock().unwrap().push(network.to_owned());
            }
            (StatusCode::NO_CONTENT, Json(json!(null)))
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let provider = DockerProvider {
        docker: explicit_client(&host, false).unwrap(),
        endpoint: endpoint::resolve_with(Some(&host), None, None, &|_| None),
        data_dir: PathBuf::new(),
        scope: "fixture".into(),
    };
    let managed = provider.list_managed().await.unwrap();
    assert_eq!(managed.len(), 3);
    for (_, handle) in managed {
        provider.terminate(&handle).await.unwrap();
    }
    server.abort();
    assert_eq!(*removed.lock().unwrap(), [expected]);
}

#[tokio::test]
async fn docker_wait_notifies_on_any_exit_and_falls_back_on_api_error() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = format!("tcp://{}", listener.local_addr().unwrap());
    let app = Router::new().fallback(|method: Method, uri: Uri| async move {
        assert_eq!(method, Method::POST);
        let path = uri.path();
        if path.ends_with("/containers/gone/wait") {
            return (StatusCode::NOT_FOUND, Json(json!({"message":"missing"})));
        }
        let code = if path.ends_with("/containers/success/wait") {
            0
        } else {
            assert!(path.ends_with("/containers/failure/wait"));
            1
        };
        (StatusCode::OK, Json(json!({"StatusCode":code})))
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let provider = DockerProvider {
        docker: explicit_client(&host, false).unwrap(),
        endpoint: endpoint::resolve_with(Some(&host), None, None, &|_| None),
        data_dir: PathBuf::new(),
        scope: "fixture".into(),
    };
    for (id, notified) in [("success", true), ("failure", true), ("gone", false)] {
        let handle = SandboxHandle {
            runtime: "docker".into(),
            external_id: id.into(),
            attrs: json!({}),
        };
        assert_eq!(provider.wait_for_exit(&handle).await, notified, "{id}");
    }
    server.abort();
}
