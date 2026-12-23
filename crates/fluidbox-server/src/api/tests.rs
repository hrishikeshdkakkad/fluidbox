use super::*;

#[test]
fn agent_names_require_nonblank_text() {
    for name in ["", " \t\n\u{2003}", "foo\0bar"] {
        assert!(matches!(
            validate_agent_name(name),
            Err(ApiError::BadRequest(_))
        ));
    }
    for name in ["reviewer", "  Étude 東京  ", "مرحبا"] {
        assert!(validate_agent_name(name).is_ok());
    }
}

#[test]
fn harnesses_payload_reports_the_resolved_enforcer_not_the_config() {
    // The value must come from the PROVIDER. Echoing config is the bug that
    // let FLUIDBOX_NETWORK_ENFORCER=cilium sit on a cluster with no enforcer.
    let body = harnesses_network_block(&fluidbox_core::traits::NoNetworkEnforcer);
    assert_eq!(body["supports_egress_grants"], serde_json::json!(false));
    assert_eq!(body["enforcer"], serde_json::json!("none"));
}

#[test]
fn harnesses_payload_reports_a_live_egress_capable_enforcer() {
    // The NoNetworkEnforcer case alone passes even if the block hardcodes
    // "none"/false. A fake that answers "cilium"/true proves BOTH fields are
    // delegated to the argument, not baked in.
    struct FakeCiliumEnforcer;

    #[async_trait::async_trait]
    impl fluidbox_core::traits::NetworkPolicyProvider for FakeCiliumEnforcer {
        async fn prepare(
            &self,
            _granted: &fluidbox_core::traits::GrantedNetwork,
        ) -> Result<(), fluidbox_core::traits::NetworkPolicyError> {
            Ok(())
        }
        async fn verify(
            &self,
            _granted: &fluidbox_core::traits::GrantedNetwork,
        ) -> Result<(), fluidbox_core::traits::NetworkPolicyError> {
            Ok(())
        }
        async fn revoke(
            &self,
            _granted: &fluidbox_core::traits::GrantedNetwork,
        ) -> Result<(), fluidbox_core::traits::NetworkPolicyError> {
            Ok(())
        }
        fn enforcer_name(&self) -> &'static str {
            "cilium"
        }
        fn supports_egress_grants(&self) -> bool {
            true
        }
    }

    let body = harnesses_network_block(&FakeCiliumEnforcer);
    assert_eq!(body["enforcer"], serde_json::json!("cilium"));
    assert_eq!(body["supports_egress_grants"], serde_json::json!(true));
}

/// `LocalCopy` is host-filesystem read access with no root and no tenant
/// meaning, and `POST /v1/sessions` admits ANY authenticated principal — so
/// the authority must be derived from the principal CLASS, not from a
/// comment about the admin token.
#[test]
fn local_copy_authority_is_operator_only() {
    let scope = TenantScope::assume(Uuid::new_v4());
    assert_eq!(
        LocalPathAuthority::of(&Principal::Operator { scope }),
        LocalPathAuthority::Operator
    );
    // Every non-operator principal — member, admin, owner, PAT alike; the
    // roles live inside UserPrincipal and none of them opens this door.
    for roles in [
        vec![],
        vec!["member".to_string()],
        vec!["owner".to_string()],
    ] {
        let user = Principal::User(crate::auth::UserPrincipal {
            tenant_id: scope.tenant_id(),
            user_id: Uuid::new_v4(),
            membership_id: Uuid::new_v4(),
            roles,
            auth: crate::auth::AuthContext::Pat {
                token_id: Uuid::new_v4(),
            },
        });
        assert_eq!(
            LocalPathAuthority::of(&user),
            LocalPathAuthority::Denied,
            "a non-operator principal must not reach a host path"
        );
    }
}

#[test]
fn same_origin_compares_parsed_origins_not_prefixes() {
    assert!(same_origin(
        "https://github.com/acme/site",
        "https://github.com"
    ));
    // Default ports are equal to elided ones.
    assert!(same_origin(
        "https://github.com:443/x",
        "https://github.com"
    ));
    // Prefix tricks that string checks would wave through.
    assert!(!same_origin(
        "https://github.com.evil.tld/acme/site",
        "https://github.com"
    ));
    assert!(!same_origin("http://github.com/x", "https://github.com"));
    assert!(!same_origin(
        "https://github.com:8443/x",
        "https://github.com"
    ));
    // The e2e file:// clone seam requires PATH containment, not merely
    // a shared scheme.
    assert!(same_origin("file:///tmp/fix/acme/site", "file:///tmp/fix"));
    assert!(same_origin("file:///tmp/fix", "file:///tmp/fix/"));
    assert!(!same_origin("file:///tmp/other/repo", "file:///tmp/fix"));
    assert!(!same_origin("file:///tmp/fixother", "file:///tmp/fix"));
    assert!(!same_origin("file:///tmp/fix", "https://github.com"));
    assert!(!same_origin("not a url", "https://github.com"));
}

#[test]
fn revision_inheritance_re_defaults_on_harness_switch() {
    // Same harness: previous value inherits.
    assert_eq!(
        inherit_unless_switched(None, Some("img:prev"), false, "img:default"),
        "img:prev"
    );
    // Harness switched: the previous harness's value must NOT leak —
    // fall to the new harness's default.
    assert_eq!(
        inherit_unless_switched(None, Some("img:prev"), true, "img:default"),
        "img:default"
    );
    // Explicit always wins, switch or not.
    assert_eq!(
        inherit_unless_switched(Some("img:mine"), Some("img:prev"), true, "img:default"),
        "img:mine"
    );
    assert_eq!(
        inherit_unless_switched(Some("img:mine"), Some("img:prev"), false, "img:default"),
        "img:mine"
    );
    // First revision (no previous): default.
    assert_eq!(
        inherit_unless_switched(None, None, false, "img:default"),
        "img:default"
    );
}

/// The reserved-name list and the ROUTER must not drift. axum matches a
/// static segment before `/{name}`, so a policy named after any static
/// `/policies/*` segment would be unreachable by its own URL — and a wrong
/// constant here is invisible to every other test (the same failure mode
/// DEVELOPING.md flags for the audience mapping, so it gets the same treatment:
/// read the router's source and compare).
///
/// Reads `main.rs` rather than the built `Router` because axum exposes no
/// way to enumerate registered paths.
#[test]
fn policy_routes_are_all_reserved() {
    let main_rs = include_str!("../main.rs");
    let mut segments: Vec<&str> = Vec::new();
    for line in main_rs.lines() {
        // `.route("/policies/<seg>...` — the FIRST segment after
        // `/policies/` is the only one that can shadow `/{name}`.
        let Some(rest) = line.split("\"/policies/").nth(1) else {
            continue;
        };
        let Some(path) = rest.split('"').next() else {
            continue;
        };
        let seg = path.split('/').next().unwrap_or_default();
        // `{name}` IS the capture this test exists to protect.
        if seg.is_empty() || seg.starts_with('{') {
            continue;
        }
        segments.push(seg);
    }
    assert!(
        !segments.is_empty(),
        "found no static /policies/* routes in main.rs — the scraper broke, \
         which would make this test vacuously green"
    );
    // The scraper understands `.route("/policies/…")` and nothing else. If
    // the policy routes are ever moved under a nested Router, every path
    // above becomes invisible and this test goes quietly vacuous — so make
    // that a loud failure instead of a silent one.
    assert!(
        !main_rs.contains(".nest(\"/policies"),
        "policy routes are now NESTED; this test only scrapes `.route(\"/policies/…\")` \
         and would no longer see them. Teach the scraper the new shape before trusting it."
    );
    for seg in &segments {
        assert!(
            fluidbox_core::policy::is_reserved_policy_name(seg),
            "route /policies/{seg} shadows /{{name}}, but '{seg}' is absent from \
             fluidbox_core::policy::RESERVED_POLICY_NAMES — a policy named '{seg}' \
             would be unreachable by its own URL. Add it there."
        );
    }
    // …and nothing is reserved that no longer needs to be (a stale entry
    // silently forbids a name users could otherwise have).
    for name in fluidbox_core::policy::RESERVED_POLICY_NAMES {
        assert!(
            segments.contains(name),
            "'{name}' is reserved but no /policies/{name} route exists — drop it \
             from RESERVED_POLICY_NAMES rather than forbidding a usable name."
        );
    }
}
