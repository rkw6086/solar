//! Transitional compatibility with the pre-rename Sprite Relay wire format.
//!
//! Orbit names are the canonical format. This module exists only so a renamed
//! Solar client can read a Sprite-era host and write the dialect that host still
//! understands. Envelope signatures, pairing, and encryption are unchanged.
//!
//! Remove this module in a later release after Sprite-era hosts are gone. There
//! is no automatic expiry.

use crate::{Error, Payload};
use serde_json::{Map, Value};

const OWNER_KEYS: &[(&str, &str)] = &[
    ("spriteId", "orbitId"),
    ("spriteIds", "orbitIds"),
    ("leadSpriteId", "leadOrbitId"),
    ("recipientSpriteId", "recipientOrbitId"),
    ("assignedSpriteId", "assignedOrbitId"),
    ("allSprites", "allOrbits"),
    ("unsharedSpriteIds", "unsharedOrbitIds"),
];

/// User or tool-owned objects. Compatibility rewrites must not enter these.
const SKIP_REWRITE: &[&str] = &["arguments", "input", "parameters"];

/// Decode a payload, accepting either the canonical Orbit format or the
/// transitional Sprite format. The boolean is true when the Sprite dialect was
/// required.
pub fn decode_payload(bytes: &[u8]) -> Result<(Payload, bool), Error> {
    let original: Value = serde_json::from_slice(bytes).map_err(|_| Error::InvalidPayload)?;
    if let Ok(payload) = serde_json::from_value::<Payload>(original.clone()) {
        // Payload::State keeps details as unstructured JSON, so a Sprite-era
        // host can still decode while nested spriteId fields remain.
        let mut rewritten = original.clone();
        rewrite_canonical_details(&mut rewritten, Direction::ToOrbit)
            .map_err(|_| Error::InvalidPayload)?;
        if rewritten != original {
            let payload = serde_json::from_value(rewritten).map_err(|_| Error::InvalidPayload)?;
            return Ok((payload, true));
        }
        return Ok((payload, false));
    }
    let mut value = original;
    rewrite_wire(&mut value, Direction::ToOrbit).map_err(|_| Error::InvalidPayload)?;
    let payload = serde_json::from_value(value).map_err(|_| Error::InvalidPayload)?;
    Ok((payload, true))
}

/// Encode a payload in the canonical Orbit format, or in the transitional
/// Sprite format when talking to a host that still speaks that dialect.
pub fn encode_payload(payload: &Payload, sprite_dialect: bool) -> Result<Vec<u8>, Error> {
    if !sprite_dialect {
        return serde_json::to_vec(payload).map_err(|_| Error::InvalidPayload);
    }
    let mut value = serde_json::to_value(payload).map_err(|_| Error::InvalidPayload)?;
    rewrite_wire(&mut value, Direction::ToSprite).map_err(|_| Error::InvalidPayload)?;
    serde_json::to_vec(&value).map_err(|_| Error::InvalidPayload)
}

/// Payloads introduced after the Sprite rename. A pre-rename host cannot decode
/// them, so a renamed client should not send them to that host.
pub fn unsupported_by_sprite_host(payload: &Payload) -> bool {
    match payload {
        Payload::StandIn { .. }
        | Payload::AgentApprovals { .. }
        | Payload::AgentGrant { .. }
        | Payload::StandInHistory { .. }
        | Payload::McpOauthApprovals { .. }
        | Payload::McpOauthDecision { .. }
        | Payload::McpOauthClients { .. }
        | Payload::McpOauthRevoke { .. } => true,
        Payload::ForOrbit { payload, .. } | Payload::ForTeam { payload, .. } => {
            unsupported_by_sprite_host(payload)
        }
        _ => false,
    }
}

/// True when a successfully decoded canonical payload is an unambiguous Orbit
/// dialect signal. Shared types such as Ping or Discover are not enough.
pub fn canonical_orbit_signal(payload: &Payload) -> bool {
    match payload {
        Payload::HostInventory { .. }
        | Payload::HostSnapshot { .. }
        | Payload::HostTeams { .. }
        | Payload::HostActivity { .. }
        | Payload::HostAttention { .. }
        | Payload::ForOrbit { .. }
        | Payload::OrbitResources { .. } => true,
        Payload::State { details, .. } => details.get("orbitId").is_some(),
        Payload::ForTeam { payload, .. } => canonical_orbit_signal(payload),
        _ => false,
    }
}

#[derive(Clone, Copy)]
enum Direction {
    ToOrbit,
    ToSprite,
}

fn rewrite_canonical_details(value: &mut Value, direction: Direction) -> Result<(), &'static str> {
    let Some(map) = value.as_object_mut() else {
        return Ok(());
    };
    if map.get("type").and_then(Value::as_str) == Some("state")
        && let Some(details) = map.get_mut("details")
    {
        rewrite_details(details, direction)?;
    }
    Ok(())
}

fn rewrite_wire(value: &mut Value, direction: Direction) -> Result<(), &'static str> {
    let Some(map) = value.as_object_mut() else {
        return Ok(());
    };
    rewrite_token(map, "type", direction)?;
    rename_owner_keys(map, direction)?;
    rename_inventory_list(map, direction)?;
    rename_attention_host(map, direction)?;
    if let Some(payload) = map.get_mut("payload") {
        rewrite_wire(payload, direction)?;
    }
    if map.get("type").and_then(Value::as_str) == Some("state")
        && let Some(details) = map.get_mut("details")
    {
        rewrite_details(details, direction)?;
    }
    if let Some(teams) = map.get_mut("teams") {
        rewrite_details(teams, direction)?;
    }
    if let Some(items) = map.get_mut("items") {
        rewrite_details(items, direction)?;
    }
    Ok(())
}

fn rewrite_details(value: &mut Value, direction: Direction) -> Result<(), &'static str> {
    match value {
        Value::Array(items) => {
            for item in items {
                rewrite_details(item, direction)?;
            }
        }
        Value::Object(map) => {
            rewrite_token(map, "kind", direction)?;
            rewrite_skill_scope(map, direction);
            rename_owner_keys(map, direction)?;
            for (key, child) in map.iter_mut() {
                if SKIP_REWRITE.contains(&key.as_str()) {
                    continue;
                }
                rewrite_details(child, direction)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn rename_owner_keys(
    map: &mut Map<String, Value>,
    direction: Direction,
) -> Result<(), &'static str> {
    for &(sprite, orbit) in OWNER_KEYS {
        let (old, new) = match direction {
            Direction::ToOrbit => (sprite, orbit),
            Direction::ToSprite => (orbit, sprite),
        };
        rename_key(map, old, new)?;
    }
    Ok(())
}

fn rename_inventory_list(
    map: &mut Map<String, Value>,
    direction: Direction,
) -> Result<(), &'static str> {
    let kind = map.get("type").and_then(Value::as_str);
    if !matches!(kind, Some("hostInventory" | "hostSnapshot")) {
        return Ok(());
    }
    let (old, new) = match direction {
        Direction::ToOrbit => ("sprites", "orbits"),
        Direction::ToSprite => ("orbits", "sprites"),
    };
    rename_key(map, old, new)
}

fn rewrite_token(
    map: &mut Map<String, Value>,
    key: &str,
    direction: Direction,
) -> Result<(), &'static str> {
    let Some(Value::String(token)) = map.get_mut(key) else {
        return Ok(());
    };
    match (direction, token.as_str()) {
        (Direction::ToOrbit, "forSprite") => *token = "forOrbit".into(),
        (Direction::ToOrbit, "spriteResources") => *token = "orbitResources".into(),
        (Direction::ToSprite, "forOrbit") => *token = "forSprite".into(),
        (Direction::ToSprite, "orbitResources") => *token = "spriteResources".into(),
        _ => {}
    }
    Ok(())
}

fn rewrite_skill_scope(map: &mut Map<String, Value>, direction: Direction) {
    let skill_like = map.contains_key("spriteIds")
        || map.contains_key("orbitIds")
        || map.contains_key("instructions");
    if !skill_like {
        return;
    }
    if let Some(Value::String(scope)) = map.get_mut("scope") {
        match direction {
            Direction::ToOrbit if scope == "sprite" => *scope = "orbit".into(),
            Direction::ToSprite if scope == "orbit" => *scope = "sprite".into(),
            _ => {}
        }
    }
}

fn rename_attention_host(
    map: &mut Map<String, Value>,
    direction: Direction,
) -> Result<(), &'static str> {
    if map.get("type").and_then(Value::as_str) != Some("hostAttention") {
        return Ok(());
    }
    let Some(Value::Array(items)) = map.get_mut("items") else {
        return Ok(());
    };
    for item in items {
        let Some(entry) = item.as_object_mut() else {
            continue;
        };
        let (old, new) = match direction {
            Direction::ToOrbit => ("sprite", "orbit"),
            Direction::ToSprite => ("orbit", "sprite"),
        };
        if entry.get(old).is_some_and(Value::is_object) {
            rename_key(entry, old, new)?;
        }
    }
    Ok(())
}

fn rename_key(map: &mut Map<String, Value>, old: &str, new: &str) -> Result<(), &'static str> {
    let Some(old_value) = map.remove(old) else {
        return Ok(());
    };
    if map.get(new).is_some_and(|existing| existing != &old_value) {
        return Err("conflicting Sprite and Orbit fields");
    }
    map.entry(new.to_owned()).or_insert(old_value);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HostedOrbit, HostedTeam, Payload, RelayAttention};

    fn sprite(id: &str, name: &str) -> HostedOrbit {
        HostedOrbit {
            id: id.into(),
            name: name.into(),
            role: "Assistant".into(),
            color: "#aabbcc".into(),
            avatar_seed: id.into(),
        }
    }

    #[test]
    fn sprite_inventory_decodes_to_canonical_orbits() {
        let wire = serde_json::json!({
            "type": "hostInventory",
            "requestId": "discover",
            "hostName": "Studio Mac",
            "version": "1.0.9",
            "sprites": [
                {"id":"nova","name":"Nova","role":"Research","color":"#aabbcc","avatarSeed":"nova"},
                {"id":"halo","name":"Halo","role":"Notes","color":"#ccbbdd","avatarSeed":"halo"},
                {"id":"atlas","name":"Atlas","role":"Code","color":"#ddeeff","avatarSeed":"atlas"}
            ]
        });
        let (payload, legacy) = decode_payload(&serde_json::to_vec(&wire).unwrap()).unwrap();
        assert!(legacy);
        match payload {
            Payload::HostInventory {
                orbits, version, ..
            } => {
                assert_eq!(version, "1.0.9");
                assert_eq!(
                    orbits
                        .iter()
                        .map(|orbit| orbit.id.as_str())
                        .collect::<Vec<_>>(),
                    ["nova", "halo", "atlas"]
                );
            }
            other => panic!("unexpected payload {other:?}"),
        }
    }

    #[test]
    fn canonical_payloads_keep_orbit_names_and_are_not_marked_legacy() {
        let payload = Payload::HostInventory {
            request_id: "discover".into(),
            host_name: "Studio Mac".into(),
            version: "2.0.0".into(),
            orbits: vec![sprite("nova", "Nova")],
        };
        let encoded = encode_payload(&payload, false).unwrap();
        let from_slice: Payload = serde_json::from_slice(&encoded).unwrap();
        let (decoded, legacy) = decode_payload(&encoded).unwrap();
        assert!(!legacy);
        assert_eq!(decoded, payload);
        assert_eq!(decoded, from_slice);
    }

    #[test]
    fn sprite_dialect_round_trips_addressed_chat_and_nested_history() {
        let request = Payload::for_orbit(
            "nova".into(),
            Payload::Chat {
                text: "Keep spriteId in the message body.".into(),
                conversation_id: Some("dm".into()),
                recipient_orbit_id: Some("nova".into()),
                attachments: vec![],
                attachment_transfers: vec![],
            },
        )
        .unwrap();
        let encoded = encode_payload(&request, true).unwrap();
        let wire: Value = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(wire["type"], "forSprite");
        assert_eq!(wire["spriteId"], "nova");
        assert_eq!(wire["payload"]["recipientSpriteId"], "nova");
        assert_eq!(
            wire["payload"]["text"],
            "Keep spriteId in the message body."
        );
        let (decoded, legacy) = decode_payload(&encoded).unwrap();
        assert!(legacy);
        assert_eq!(decoded, request);

        let history = Payload::State {
            request_id: Some("status".into()),
            name: "Nova".into(),
            version: "1.0.9".into(),
            details: serde_json::json!({
                "kind": "status",
                "spriteId": "nova",
                "conversationId": "dm",
                "messages": [{
                    "id": "m1",
                    "conversationId": "dm",
                    "spriteId": "nova",
                    "role": "assistant",
                    "content": "literal spriteId stays",
                    "createdAt": "before",
                    "toolActivity": {
                        "name": "memory_save",
                        "arguments": {"sprites": ["keep-me"], "orbits": ["also-keep"]}
                    }
                }],
                "tasks": [{"id":"t1","conversationId":"dm","spriteId":"nova","status":"running","summary":"Work","createdAt":"before"}],
                "approvals": []
            }),
        };
        let encoded = encode_payload(&history, true).unwrap();
        let (decoded, legacy) = decode_payload(&encoded).unwrap();
        assert!(legacy);
        match decoded {
            Payload::State { details, .. } => {
                assert_eq!(details["orbitId"], "nova");
                assert_eq!(details["messages"][0]["orbitId"], "nova");
                assert_eq!(details["messages"][0]["content"], "literal spriteId stays");
                assert_eq!(
                    details["messages"][0]["toolActivity"]["arguments"]["sprites"],
                    serde_json::json!(["keep-me"])
                );
                assert_eq!(
                    details["messages"][0]["toolActivity"]["arguments"]["orbits"],
                    serde_json::json!(["also-keep"])
                );
                assert!(details.get("spriteId").is_none());
            }
            other => panic!("unexpected payload {other:?}"),
        }
    }

    #[test]
    fn canonical_state_does_not_rewrite_tool_arguments_keyed_sprites_or_orbits() {
        let payload = Payload::State {
            request_id: Some("status".into()),
            name: "Nova".into(),
            version: "2.0.0".into(),
            details: serde_json::json!({
                "kind": "status",
                "orbitId": "nova",
                "messages": [{
                    "id": "m1",
                    "toolActivity": {
                        "arguments": {"sprites": ["user"], "orbits": ["user"]}
                    }
                }]
            }),
        };
        let encoded = encode_payload(&payload, false).unwrap();
        let (decoded, legacy) = decode_payload(&encoded).unwrap();
        assert!(!legacy);
        assert_eq!(decoded, payload);
        match decoded {
            Payload::State { details, .. } => {
                assert_eq!(
                    details["messages"][0]["toolActivity"]["arguments"]["sprites"],
                    serde_json::json!(["user"])
                );
            }
            other => panic!("unexpected payload {other:?}"),
        }
    }

    #[test]
    fn sprite_teams_attention_and_resources_decode() {
        let teams = serde_json::json!({
            "type": "hostTeams",
            "requestId": "teams",
            "hostName": "Studio Mac",
            "teams": [{
                "id": "launch",
                "name": "Launch",
                "objective": "Ship",
                "spriteIds": ["nova", "halo"],
                "leadSpriteId": "nova"
            }]
        });
        let (payload, legacy) = decode_payload(&serde_json::to_vec(&teams).unwrap()).unwrap();
        assert!(legacy);
        assert_eq!(
            payload,
            Payload::HostTeams {
                request_id: "teams".into(),
                host_name: "Studio Mac".into(),
                teams: vec![HostedTeam {
                    id: "launch".into(),
                    name: "Launch".into(),
                    objective: "Ship".into(),
                    orbit_ids: vec!["nova".into(), "halo".into()],
                    lead_orbit_id: "nova".into(),
                }],
            }
        );

        let attention = Payload::HostAttention {
            items: vec![RelayAttention {
                id: "alert".into(),
                orbit: sprite("nova", "Nova"),
                conversation_id: "dm".into(),
                kind: "reply".into(),
                title: "Done".into(),
                created_at: "now".into(),
            }],
            approval_ids: None,
            sampled_at: 1,
        };
        let encoded = encode_payload(&attention, true).unwrap();
        let wire: Value = serde_json::from_slice(&encoded).unwrap();
        assert!(wire["items"][0].get("sprite").is_some());
        let (decoded, legacy) = decode_payload(&encoded).unwrap();
        assert!(legacy);
        assert_eq!(decoded, attention);

        let resources = Payload::for_orbit(
            "nova".into(),
            Payload::OrbitResources {
                kind: crate::ResourceKind::Memories,
                before: None,
            },
        )
        .unwrap();
        let encoded = encode_payload(&resources, true).unwrap();
        let wire: Value = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(wire["payload"]["type"], "spriteResources");
        let (decoded, _) = decode_payload(&encoded).unwrap();
        assert_eq!(decoded, resources);
    }

    #[test]
    fn conflicting_sprite_and_orbit_fields_are_rejected() {
        let wire = serde_json::json!({
            "type": "hostInventory",
            "requestId": "discover",
            "hostName": "Studio Mac",
            "version": "1.0.9",
            "sprites": [],
            "orbits": [{"id":"nova","name":"Nova","role":"Research","color":"#aabbcc","avatarSeed":"nova"}]
        });
        assert!(decode_payload(&serde_json::to_vec(&wire).unwrap()).is_err());
    }

    #[test]
    fn sprite_hosts_cannot_receive_post_rename_stand_in_payloads() {
        assert!(unsupported_by_sprite_host(&Payload::StandIn {
            orbit_id: "nova".into(),
            expires_at: 1,
            update: None,
        }));
        assert!(!unsupported_by_sprite_host(&Payload::Discover {
            expires_at: 1
        }));
    }
}
