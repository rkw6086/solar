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

const KEYS: &[(&str, &str)] = &[
    ("spriteId", "orbitId"),
    ("spriteIds", "orbitIds"),
    ("leadSpriteId", "leadOrbitId"),
    ("recipientSpriteId", "recipientOrbitId"),
    ("assignedSpriteId", "assignedOrbitId"),
    ("allSprites", "allOrbits"),
    ("unsharedSpriteIds", "unsharedOrbitIds"),
    ("sprites", "orbits"),
];

/// Decode a payload, accepting either the canonical Orbit format or the
/// transitional Sprite format. The boolean is true when the Sprite dialect was
/// required.
pub fn decode_payload(bytes: &[u8]) -> Result<(Payload, bool), Error> {
    let original: Value = serde_json::from_slice(bytes).map_err(|_| Error::InvalidPayload)?;
    if let Ok(payload) = serde_json::from_value::<Payload>(original.clone()) {
        // Payload::State keeps details as unstructured JSON, so a Sprite-era
        // host can still decode while nested spriteId fields remain.
        let mut rewritten = original.clone();
        rewrite(&mut rewritten, Direction::ToOrbit).map_err(|_| Error::InvalidPayload)?;
        if rewritten != original {
            let payload = serde_json::from_value(rewritten).map_err(|_| Error::InvalidPayload)?;
            return Ok((payload, true));
        }
        return Ok((payload, false));
    }
    let mut value = original;
    rewrite(&mut value, Direction::ToOrbit).map_err(|_| Error::InvalidPayload)?;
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
    rewrite(&mut value, Direction::ToSprite).map_err(|_| Error::InvalidPayload)?;
    serde_json::to_vec(&value).map_err(|_| Error::InvalidPayload)
}

#[derive(Clone, Copy)]
enum Direction {
    ToOrbit,
    ToSprite,
}

fn rewrite(value: &mut Value, direction: Direction) -> Result<(), &'static str> {
    match value {
        Value::Array(items) => {
            for item in items {
                rewrite(item, direction)?;
            }
        }
        Value::Object(map) => rewrite_object(map, direction)?,
        _ => {}
    }
    Ok(())
}

fn rewrite_object(map: &mut Map<String, Value>, direction: Direction) -> Result<(), &'static str> {
    rewrite_token(map, "type", direction)?;
    rewrite_token(map, "kind", direction)?;
    if let Some(Value::String(scope)) = map.get_mut("scope") {
        match direction {
            Direction::ToOrbit if scope == "sprite" => *scope = "orbit".into(),
            Direction::ToSprite if scope == "orbit" => *scope = "sprite".into(),
            _ => {}
        }
    }
    rename_attention_host(map, direction)?;
    for &(sprite, orbit) in KEYS {
        let (old, new) = match direction {
            Direction::ToOrbit => (sprite, orbit),
            Direction::ToSprite => (orbit, sprite),
        };
        rename_key(map, old, new)?;
    }
    for child in map.values_mut() {
        rewrite(child, direction)?;
    }
    Ok(())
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

fn rename_attention_host(
    map: &mut Map<String, Value>,
    direction: Direction,
) -> Result<(), &'static str> {
    let (old, new) = match direction {
        Direction::ToOrbit => ("sprite", "orbit"),
        Direction::ToSprite => ("orbit", "sprite"),
    };
    if map.get(old).is_some_and(Value::is_object) {
        rename_key(map, old, new)?;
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
        let wire: Value = serde_json::from_slice(&encoded).unwrap();
        assert!(wire.get("orbits").is_some());
        assert!(wire.get("sprites").is_none());
        let (decoded, legacy) = decode_payload(&encoded).unwrap();
        assert!(!legacy);
        assert_eq!(decoded, payload);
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
                    "createdAt": "before"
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
                assert!(details.get("spriteId").is_none());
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
}
