//! `run --bind SLOT=CONNECTION`: pin a requirement slot to a connection for
//! one run. Resolution only — the control plane verifies every binding
//! (tenant, caller authority, connector match, snapshot) when it freezes the
//! run; this module just turns a name into the id it sends.

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::client::Client;

/// What a `--bind SLOT=CONNECTION` names: a connection id, or an exact display
/// name to look up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindTarget {
    Id(Uuid),
    Name(String),
}

pub fn parse_bind(arg: &str) -> Result<(String, BindTarget)> {
    let (slot, value) = arg.split_once('=').ok_or_else(|| {
        anyhow!("--bind {arg}: expected SLOT=CONNECTION, e.g. device=dev-machine-01")
    })?;
    let (slot, value) = (slot.trim(), value.trim());
    if slot.is_empty() {
        bail!("--bind {arg}: the slot name is empty");
    }
    if value.is_empty() {
        bail!("--bind {arg}: the connection is empty");
    }
    let target = match Uuid::parse_str(value) {
        Ok(id) => BindTarget::Id(id),
        Err(_) => BindTarget::Name(value.to_string()),
    };
    Ok((slot.to_string(), target))
}

/// The ACTIVE connection whose display name is exactly `name`. Zero or several
/// matches is an error that lists what there is to choose from.
pub fn pick_connection(connections: &[Value], name: &str) -> Result<Uuid> {
    let str_of = |c: &Value, k: &str| c.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let hits: Vec<&Value> = connections
        .iter()
        .filter(|c| str_of(c, "status") == "active" && str_of(c, "display_name") == name)
        .collect();
    let describe = |c: &Value| {
        format!(
            "{}  {:<8}  {}",
            str_of(c, "id"),
            str_of(c, "provider"),
            str_of(c, "display_name")
        )
    };
    match hits.as_slice() {
        [one] => Uuid::parse_str(&str_of(one, "id"))
            .map_err(|_| anyhow!("connection '{name}' has no valid id")),
        [] => {
            let active: Vec<String> = connections
                .iter()
                .filter(|c| str_of(c, "status") == "active")
                .map(describe)
                .collect();
            if active.is_empty() {
                bail!("no active connection is named '{name}' (there are no active connections)");
            }
            bail!(
                "no active connection is named '{name}'. Active connections:\n  {}",
                active.join("\n  ")
            )
        }
        many => bail!(
            "{} active connections are named '{name}' — bind by id instead:\n  {}",
            many.len(),
            many.iter()
                .map(|c| describe(c))
                .collect::<Vec<_>>()
                .join("\n  ")
        ),
    }
}

/// Resolve every `--bind` into the `bindings` object of `POST /v1/sessions`
/// (`None` when there are none). Connections are listed at most once, and only
/// when some binding names a connection rather than an id.
pub async fn resolve_bindings(client: &Client, binds: &[String]) -> Result<Option<Value>> {
    if binds.is_empty() {
        return Ok(None);
    }
    let mut parsed = Vec::with_capacity(binds.len());
    for b in binds {
        let (slot, target) = parse_bind(b)?;
        if parsed
            .iter()
            .any(|(s, _): &(String, BindTarget)| *s == slot)
        {
            bail!("--bind names the slot '{slot}' twice");
        }
        parsed.push((slot, target));
    }
    let listing = if parsed.iter().any(|(_, t)| matches!(t, BindTarget::Name(_))) {
        let res = client.get("/v1/connections").await?;
        res["connections"].as_array().cloned().unwrap_or_default()
    } else {
        Vec::new()
    };
    let mut out = Map::new();
    for (slot, target) in parsed {
        let id = match target {
            BindTarget::Id(id) => id,
            BindTarget::Name(name) => {
                pick_connection(&listing, &name).with_context(|| format!("--bind {slot}={name}"))?
            }
        };
        out.insert(slot, json!(id));
    }
    Ok(Some(Value::Object(out)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bind_parses_ids_and_names_and_refuses_malformed() {
        let id = Uuid::now_v7();
        assert_eq!(
            parse_bind(&format!("device={id}")).unwrap(),
            ("device".into(), BindTarget::Id(id))
        );
        assert_eq!(
            parse_bind("device=dev-machine-01").unwrap(),
            ("device".into(), BindTarget::Name("dev-machine-01".into()))
        );
        assert!(parse_bind("device").is_err(), "missing =");
        assert!(parse_bind("=dev-machine-01").is_err(), "empty slot");
        assert!(parse_bind("device=").is_err(), "empty connection");
    }

    #[test]
    fn a_bound_name_must_match_exactly_one_active_connection() {
        let a = Uuid::now_v7();
        let b = Uuid::now_v7();
        let list = vec![
            json!({"id": a, "provider": "device", "status": "active", "display_name": "mac-1"}),
            json!({"id": b, "provider": "device", "status": "active", "display_name": "mac-2"}),
            json!({"id": Uuid::now_v7(), "provider": "device", "status": "revoked", "display_name": "mac-1"}),
            json!({"id": Uuid::now_v7(), "provider": "device", "status": "active", "display_name": "twin"}),
            json!({"id": Uuid::now_v7(), "provider": "device", "status": "active", "display_name": "twin"}),
        ];
        assert_eq!(pick_connection(&list, "mac-1").unwrap(), a);
        assert_eq!(pick_connection(&list, "mac-2").unwrap(), b);
        let none = pick_connection(&list, "MAC-1").unwrap_err().to_string();
        assert!(none.contains("mac-2"), "lists candidates: {none}");
        let twins = pick_connection(&list, "twin").unwrap_err().to_string();
        assert!(twins.contains("2 active connections"), "{twins}");
    }
}
