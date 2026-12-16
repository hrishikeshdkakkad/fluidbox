//! Which Docker daemon to talk to — resolved the way the `docker` CLI resolves it.
//!
//! bollard's local defaults know two sources: `DOCKER_HOST`, and otherwise
//! `/var/run/docker.sock`. The `docker` CLI has a third, and on a developer
//! machine it is usually the one in force: the active **context**
//! (`docker context use …`, or `DOCKER_CONTEXT`). colima, OrbStack, Rancher
//! Desktop and Docker Desktop each install one, and several of them do not own
//! the default socket at all.
//!
//! The mismatch is silent and expensive. `docker info` passes, `just doctor`
//! passes, the control plane boots — and the first run fails at provisioning
//! with `create_network: Error in the hyper legacy client: client error
//! (Connect)`, because the server was talking to a socket nothing listens on
//! while every preflight talked to the real daemon. `scripts/demo.sh` worked
//! around it by exporting `DOCKER_HOST` before launching the server; this module
//! removes the need, so `cargo run -p fluidbox-server` behaves the same as the
//! `docker` command next to it.
//!
//! Precedence mirrors the CLI: `DOCKER_HOST` → `DOCKER_CONTEXT` → the
//! `currentContext` in `$DOCKER_CONFIG/config.json` (default `~/.docker`) → the
//! default socket. An explicit `DOCKER_HOST` keeps the exact pre-existing
//! connection path (see [`Endpoint::context_host`]), so nothing changes for a
//! deployment that already sets it — including the server image, which has no
//! docker config directory and therefore resolves to the default socket as
//! before.

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Where the resolved endpoint came from. Carried into log lines and error
/// messages so "which daemon did the control plane use?" has a stated answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// `DOCKER_HOST` was set; bollard's own handling of it is left untouched.
    EnvHost(String),
    /// The active docker context named an endpoint.
    Context { name: String, host: String },
    /// No override anywhere: the platform default socket.
    Default,
    /// A context is active but its metadata could not be read, so the default
    /// socket is used. Kept distinct from [`Source::Default`] because it is the
    /// state worth a warning: the operator believes a context is in force.
    ContextUnreadable { name: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub source: Source,
}

impl Endpoint {
    /// The host to hand to `Docker::connect_with_host`, when the endpoint came
    /// from a docker context. `None` means "use bollard's local defaults",
    /// which is the unchanged behavior for `DOCKER_HOST` and for the default
    /// socket.
    pub fn context_host(&self) -> Option<&str> {
        match &self.source {
            Source::Context { host, .. } => Some(host),
            _ => None,
        }
    }

    /// One line a person can act on, e.g.
    /// `unix:///Users/me/.colima/default/docker.sock (docker context 'colima')`.
    pub fn describe(&self) -> String {
        match &self.source {
            Source::EnvHost(h) => format!("{h} (from DOCKER_HOST)"),
            Source::Context { name, host } => format!("{host} (docker context '{name}')"),
            Source::Default => "the default socket /var/run/docker.sock".to_string(),
            Source::ContextUnreadable { name } => format!(
                "the default socket /var/run/docker.sock (docker context '{name}' is active \
                 but its metadata could not be read)"
            ),
        }
    }
}

/// Resolve from explicit inputs. `read` returns a file's contents, or `None` if
/// it cannot be read — injected so the precedence rules are testable without
/// touching the process environment or the real `~/.docker`.
pub fn resolve_with(
    docker_host: Option<&str>,
    docker_context: Option<&str>,
    config_dir: Option<&Path>,
    read: &dyn Fn(&Path) -> Option<String>,
) -> Endpoint {
    fn nonempty(v: Option<&str>) -> Option<&str> {
        v.map(str::trim).filter(|s| !s.is_empty())
    }

    if let Some(host) = nonempty(docker_host) {
        return Endpoint {
            source: Source::EnvHost(host.to_string()),
        };
    }
    let Some(dir) = config_dir else {
        return Endpoint {
            source: Source::Default,
        };
    };
    let name = match nonempty(docker_context) {
        Some(n) => Some(n.to_string()),
        None => read(&dir.join("config.json"))
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
            .and_then(|v| {
                v.get("currentContext")
                    .and_then(|c| c.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            }),
    };
    let Some(name) = name.filter(|n| n != "default") else {
        return Endpoint {
            source: Source::Default,
        };
    };
    // The CLI stores each context under the hex SHA-256 of its NAME.
    let digest = hex::encode(Sha256::digest(name.as_bytes()));
    let meta = dir
        .join("contexts")
        .join("meta")
        .join(digest)
        .join("meta.json");
    let host = read(&meta)
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|v| {
            v.pointer("/Endpoints/docker/Host")
                .and_then(|h| h.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        });
    match host {
        Some(host) => Endpoint {
            source: Source::Context { name, host },
        },
        None => Endpoint {
            source: Source::ContextUnreadable { name },
        },
    }
}

/// Resolve from this process's environment and the real docker config directory.
pub fn resolve_from_env() -> Endpoint {
    let var = |k: &str| std::env::var(k).ok();
    let config_dir = var("DOCKER_CONFIG")
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            var("HOME")
                .or_else(|| var("USERPROFILE"))
                .filter(|s| !s.trim().is_empty())
                .map(|home| PathBuf::from(home).join(".docker"))
        });
    resolve_with(
        var("DOCKER_HOST").as_deref(),
        var("DOCKER_CONTEXT").as_deref(),
        config_dir.as_deref(),
        &|p| std::fs::read_to_string(p).ok(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const DIR: &str = "/home/dev/.docker";

    fn meta_path(name: &str) -> String {
        format!(
            "{DIR}/contexts/meta/{}/meta.json",
            hex::encode(Sha256::digest(name.as_bytes()))
        )
    }

    fn meta(name: &str, host: &str) -> String {
        serde_json::json!({
            "Name": name,
            "Metadata": {},
            "Endpoints": { "docker": { "Host": host, "SkipTLSVerify": false } }
        })
        .to_string()
    }

    fn resolve(host: Option<&str>, ctx: Option<&str>, files: &[(String, String)]) -> Endpoint {
        let files: HashMap<PathBuf, String> = files
            .iter()
            .map(|(p, c)| (PathBuf::from(p), c.clone()))
            .collect();
        resolve_with(host, ctx, Some(Path::new(DIR)), &|p| files.get(p).cloned())
    }

    fn config(current: &str) -> (String, String) {
        (
            format!("{DIR}/config.json"),
            serde_json::json!({ "currentContext": current }).to_string(),
        )
    }

    #[test]
    fn the_cli_stores_a_context_under_the_sha256_of_its_name() {
        // Pinned against real `docker context` directories (docker 29): these
        // are the names the CLI created under ~/.docker/contexts/meta/ for the
        // contexts "colima" and "desktop-linux". If the derivation here drifts
        // from the CLI's, every context lookup silently misses and the server
        // quietly falls back to the default socket — the bug this module fixes.
        assert_eq!(
            meta_path("colima"),
            format!(
                "{DIR}/contexts/meta/\
                 f24fd3749c1368328e2b149bec149cb6795619f244c5b584e844961215dadd16/meta.json"
            )
        );
        assert_eq!(
            meta_path("desktop-linux"),
            format!(
                "{DIR}/contexts/meta/\
                 fe9c6bd7a66301f49ca9b6a70b217107cd1284598bfc254700c989b916da791e/meta.json"
            )
        );
    }

    #[test]
    fn the_active_context_from_config_json_wins_over_the_default_socket() {
        let ep = resolve(
            None,
            None,
            &[
                config("colima"),
                (
                    meta_path("colima"),
                    meta("colima", "unix:///Users/dev/.colima/default/docker.sock"),
                ),
            ],
        );
        assert_eq!(
            ep.context_host(),
            Some("unix:///Users/dev/.colima/default/docker.sock")
        );
        assert!(ep.describe().contains("docker context 'colima'"));
    }

    #[test]
    fn docker_host_keeps_the_pre_existing_path_untouched() {
        // An explicit DOCKER_HOST must not be second-guessed by a context:
        // `context_host` is None, so the caller stays on bollard's defaults.
        let ep = resolve(
            Some("unix:///run/user/1000/docker.sock"),
            Some("colima"),
            &[
                config("colima"),
                (
                    meta_path("colima"),
                    meta("colima", "unix:///elsewhere.sock"),
                ),
            ],
        );
        assert_eq!(ep.context_host(), None);
        assert_eq!(
            ep.source,
            Source::EnvHost("unix:///run/user/1000/docker.sock".into())
        );
    }

    #[test]
    fn docker_context_env_overrides_config_json() {
        let ep = resolve(
            None,
            Some("orbstack"),
            &[
                config("colima"),
                (meta_path("colima"), meta("colima", "unix:///colima.sock")),
                (meta_path("orbstack"), meta("orbstack", "unix:///orb.sock")),
            ],
        );
        assert_eq!(ep.context_host(), Some("unix:///orb.sock"));
    }

    #[test]
    fn the_default_context_and_a_missing_config_resolve_to_the_default_socket() {
        assert_eq!(resolve(None, None, &[]).source, Source::Default);
        assert_eq!(
            resolve(None, None, &[config("default")]).source,
            Source::Default
        );
        assert_eq!(resolve(None, Some("default"), &[]).source, Source::Default);
        // No config directory at all (the server image): the default socket.
        let ep = resolve_with(None, None, None, &|_| None);
        assert_eq!(ep.source, Source::Default);
    }

    #[test]
    fn empty_or_blank_overrides_are_treated_as_unset() {
        let files = [
            config("colima"),
            (meta_path("colima"), meta("colima", "unix:///colima.sock")),
        ];
        let ep = resolve(Some("   "), Some(""), &files);
        assert_eq!(ep.context_host(), Some("unix:///colima.sock"));
    }

    #[test]
    fn an_active_context_with_unreadable_metadata_is_reported_not_hidden() {
        // The operator believes a context is in force. Falling back is right;
        // saying nothing about it is not.
        let ep = resolve(None, None, &[config("gone")]);
        assert_eq!(
            ep.source,
            Source::ContextUnreadable {
                name: "gone".into()
            }
        );
        assert_eq!(ep.context_host(), None);
        assert!(ep.describe().contains("could not be read"));

        let ep = resolve(
            None,
            None,
            &[config("broken"), (meta_path("broken"), "{not json".into())],
        );
        assert!(matches!(ep.source, Source::ContextUnreadable { .. }));
    }
}
