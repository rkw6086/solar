//! Host-side MCP agent grants, per-Orbit stand-in policy, and audit history.
use crate::{
    engine::Engine,
    model::{Approval, Conversation, now},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use solar_relay_protocol::{
    AgentGrant, MAX_STAND_IN_REASON_BYTES, PublicDevice, Role, STAND_IN_TIMEOUT_SECS,
    StandInDecision, StandInPolicy, StandInUpdate,
};
use std::collections::BTreeSet;

pub const POLICY_KIND: &str = "standin_policy";
pub const GRANT_KIND: &str = "mcp_agent_grant";
pub const CLOCK_KIND: &str = "standin_clock";
pub const AUDIT_KIND: &str = "standin_audit";
pub const THREAD_KIND: &str = "mcp_agent_thread";
const MAX_AUDIT: usize = 256;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApprovalClock {
    approval_id: String,
    orbit_id: String,
    first_seen: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AgentThread {
    agent_id: String,
    orbit_id: String,
    conversation_id: String,
}

pub fn blocked_tool(tool: &str) -> bool {
    let tool = tool.to_ascii_lowercase();
    tool.starts_with("vault_")
        || tool.starts_with("secret")
        || tool.contains("pairing")
        || tool.contains("permission")
        || tool.contains("terminal")
        || tool.contains("tunnel")
        || matches!(
            tool.as_str(),
            "container_settings" | "save_settings" | "save_orbit" | "browser_tunnel"
        )
}

pub fn validate_reason(reason: Option<&str>) -> Result<String, String> {
    let reason = reason.unwrap_or("").trim();
    if reason.is_empty() {
        return Err("Enter a reason for this stand-in decision.".into());
    }
    if reason.len() > MAX_STAND_IN_REASON_BYTES || reason.chars().any(char::is_control) {
        return Err("Keep the stand-in reason on one line, up to 500 bytes.".into());
    }
    Ok(reason.to_owned())
}

pub fn policy(engine: &Engine, orbit_id: &str) -> Result<StandInPolicy, String> {
    Ok(engine
        .store
        .get::<StandInPolicy>(POLICY_KIND, orbit_id)?
        .unwrap_or(StandInPolicy {
            orbit_id: orbit_id.to_owned(),
            timeout_secs: STAND_IN_TIMEOUT_SECS,
            ..StandInPolicy::default()
        }))
}

pub fn save_policy(engine: &Engine, policy: &StandInPolicy) -> Result<StandInPolicy, String> {
    policy.validate().map_err(str::to_owned)?;
    engine.store.put(POLICY_KIND, &policy.orbit_id, policy)?;
    engine.changed();
    Ok(policy.clone())
}

pub fn apply_update(
    engine: &Engine,
    orbit_id: &str,
    update: &StandInUpdate,
) -> Result<StandInPolicy, String> {
    let mut policy = policy(engine, orbit_id)?;
    if let Some(enabled) = update.enabled {
        policy.enabled = enabled;
        if !enabled {
            policy.away = false;
        }
    }
    if let Some(away) = update.away {
        policy.away = away && policy.enabled;
    }
    if let Some(timeout_secs) = update.timeout_secs {
        policy.timeout_secs = timeout_secs;
    }
    save_policy(engine, &policy)
}

pub fn grant(engine: &Engine, device_id: &str) -> Result<Option<AgentGrant>, String> {
    engine.store.get(GRANT_KIND, device_id)
}

pub fn grants(engine: &Engine) -> Result<Vec<AgentGrant>, String> {
    let mut grants = engine.store.list::<AgentGrant>(GRANT_KIND)?;
    grants.sort_by(|a, b| a.name.cmp(&b.name).then(a.device_id.cmp(&b.device_id)));
    Ok(grants)
}

pub fn save_grant(engine: &Engine, grant: &AgentGrant) -> Result<AgentGrant, String> {
    grant.validate().map_err(str::to_owned)?;
    engine.store.put(GRANT_KIND, &grant.device_id, grant)?;
    engine.changed();
    Ok(grant.clone())
}

pub fn permits_orbit(engine: &Engine, agent_id: &str, orbit_id: &str) -> Result<bool, String> {
    Ok(grant(engine, agent_id)?.is_some_and(|grant| grant.permits_orbit(orbit_id)))
}

pub fn permitted_orbits(engine: &Engine, agent_id: &str) -> Result<BTreeSet<String>, String> {
    Ok(grant(engine, agent_id)?
        .filter(|grant| grant.enabled)
        .map(|grant| grant.orbit_ids.into_iter().collect())
        .unwrap_or_default())
}

pub fn observe_approval(engine: &Engine, approval: &Approval) -> Result<i64, String> {
    if let Some(clock) = engine
        .store
        .get::<ApprovalClock>(CLOCK_KIND, &approval.id)?
    {
        return Ok(clock.first_seen);
    }
    let first_seen = chrono::Utc::now().timestamp();
    engine.store.put(
        CLOCK_KIND,
        &approval.id,
        &ApprovalClock {
            approval_id: approval.id.clone(),
            orbit_id: approval.orbit_id.clone(),
            first_seen,
        },
    )?;
    Ok(first_seen)
}

pub fn eligibility(
    engine: &Engine,
    agent_id: &str,
    approval: &Approval,
    now: i64,
) -> Result<Value, String> {
    let policy = policy(engine, &approval.orbit_id)?;
    let granted = permits_orbit(engine, agent_id, &approval.orbit_id)?;
    let blocked = blocked_tool(&approval.tool);
    let first_seen = observe_approval(engine, approval)?;
    let elapsed = now.saturating_sub(first_seen).max(0) as u64;
    let remaining = policy.timeout_secs.saturating_sub(elapsed);
    let timed_out = elapsed >= policy.timeout_secs;
    let eligible = granted && policy.enabled && !blocked && (policy.away || timed_out);
    Ok(json!({
        "id": approval.id,
        "taskId": approval.task_id,
        "orbitId": approval.orbit_id,
        "tool": approval.tool,
        "arguments": approval.arguments,
        "standInEnabled": policy.enabled,
        "standInAway": policy.away,
        "standInEligible": eligible,
        "standInBlocked": blocked,
        "secondsRemaining": if policy.away || timed_out { 0 } else { remaining },
        "timeoutSecs": policy.timeout_secs,
        "firstSeen": first_seen,
    }))
}

pub fn require_stand_in(
    engine: &Engine,
    sender: &PublicDevice,
    approval: &Approval,
    reason: Option<&str>,
) -> Result<String, String> {
    if !sender.role.is_agent() {
        return Err("Only an MCP agent can use stand-in approval.".into());
    }
    if !permits_orbit(engine, &sender.id, &approval.orbit_id)? {
        return Err("This MCP agent cannot use that Orbit.".into());
    }
    if blocked_tool(&approval.tool) {
        return Err("A stand-in agent cannot approve this request.".into());
    }
    let policy = policy(engine, &approval.orbit_id)?;
    if !policy.enabled {
        return Err("Stand-in is off for this Orbit.".into());
    }
    let now = chrono::Utc::now().timestamp();
    let first_seen = observe_approval(engine, approval)?;
    if !policy.away && now.saturating_sub(first_seen) < policy.timeout_secs as i64 {
        return Err("Wait for the owner or the stand-in timeout before answering.".into());
    }
    validate_reason(reason)
}

pub fn record_decision(
    engine: &Engine,
    sender: &PublicDevice,
    approval: &Approval,
    allow: bool,
    reason: &str,
) -> Result<StandInDecision, String> {
    let grant = grant(engine, &sender.id)?;
    let decision = StandInDecision {
        id: crate::model::id(),
        approval_id: approval.id.clone(),
        orbit_id: approval.orbit_id.clone(),
        agent_id: sender.id.clone(),
        agent_name: grant
            .as_ref()
            .map(|grant| grant.name.clone())
            .unwrap_or_else(|| "MCP agent".into()),
        allow,
        reason: reason.to_owned(),
        decided_at: now(),
    };
    engine.store.put(AUDIT_KIND, &decision.id, &decision)?;
    let mut history = history(engine, Some(&approval.orbit_id))?;
    if history.len() > MAX_AUDIT {
        history.sort_by(|a, b| a.decided_at.cmp(&b.decided_at));
        for stale in history.iter().take(history.len() - MAX_AUDIT) {
            let _ = engine.store.remove(AUDIT_KIND, &stale.id);
        }
    }
    engine.changed();
    Ok(decision)
}

pub fn history(engine: &Engine, orbit_id: Option<&str>) -> Result<Vec<StandInDecision>, String> {
    let mut items = engine.store.list::<StandInDecision>(AUDIT_KIND)?;
    if let Some(orbit_id) = orbit_id {
        items.retain(|item| item.orbit_id == orbit_id);
    }
    items.sort_by(|a, b| b.decided_at.cmp(&a.decided_at).then(a.id.cmp(&b.id)));
    Ok(items)
}

pub fn agent_thread(
    engine: &Engine,
    agent_id: &str,
    orbit_id: &str,
) -> Result<Conversation, String> {
    let key = format!("{agent_id}:{orbit_id}");
    if let Some(saved) = engine.store.get::<AgentThread>(THREAD_KIND, &key)?
        && let Some(conversation) = engine
            .store
            .get::<Conversation>("conversations", &saved.conversation_id)?
        && conversation.lead_orbit_id == orbit_id
    {
        return Ok(conversation);
    }
    let conversation = engine.create_agent_thread(orbit_id)?;
    engine.store.put(
        THREAD_KIND,
        &key,
        &AgentThread {
            agent_id: agent_id.to_owned(),
            orbit_id: orbit_id.to_owned(),
            conversation_id: conversation.id.clone(),
        },
    )?;
    Ok(conversation)
}

pub fn pending_approvals(
    engine: &Engine,
    agent_id: &str,
    orbit_id: Option<&str>,
) -> Result<Vec<Value>, String> {
    let allowed = permitted_orbits(engine, agent_id)?;
    let pending = engine
        .approvals
        .lock()
        .map_err(|_| "Approvals are unavailable.")?;
    let now = chrono::Utc::now().timestamp();
    let mut items = Vec::new();
    for (approval, _) in pending.values() {
        if !allowed.contains(&approval.orbit_id) {
            continue;
        }
        if orbit_id.is_some_and(|id| id != approval.orbit_id) {
            continue;
        }
        items.push(eligibility(engine, agent_id, approval, now)?);
    }
    items.sort_by(|a, b| {
        a["orbitId"]
            .as_str()
            .cmp(&b["orbitId"].as_str())
            .then(a["id"].as_str().cmp(&b["id"].as_str()))
    });
    Ok(items)
}

pub fn require_user(role: Role) -> Result<(), String> {
    if role.is_user() {
        Ok(())
    } else {
        Err("This action needs a paired user device.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{engine::Engine, model::Approval, test_support::add_assistant};
    use solar_relay_protocol::Identity;

    fn approval(tool: &str) -> Approval {
        Approval {
            id: "approval-1".into(),
            task_id: "task-1".into(),
            orbit_id: "assistant".into(),
            tool: tool.into(),
            arguments: json!({}),
        }
    }

    #[test]
    fn stand_in_waits_for_timeout_unless_away_and_never_covers_blocked_tools() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        add_assistant(&engine);
        let agent = Identity::generate(Role::Agent);
        save_grant(
            &engine,
            &AgentGrant {
                device_id: agent.public().id.clone(),
                name: "Relay helper".into(),
                orbit_ids: vec!["assistant".into()],
                enabled: true,
            },
        )
        .unwrap();
        save_policy(
            &engine,
            &StandInPolicy {
                orbit_id: "assistant".into(),
                enabled: true,
                away: false,
                timeout_secs: STAND_IN_TIMEOUT_SECS,
            },
        )
        .unwrap();
        let pending = approval("shell_run");
        engine.approvals.lock().unwrap().insert(
            pending.id.clone(),
            (pending.clone(), tokio::sync::oneshot::channel().0),
        );
        assert!(
            require_stand_in(&engine, agent.public(), &pending, Some("Need to continue")).is_err()
        );
        apply_update(
            &engine,
            "assistant",
            &StandInUpdate {
                away: Some(true),
                ..StandInUpdate::default()
            },
        )
        .unwrap();
        assert_eq!(
            require_stand_in(&engine, agent.public(), &pending, Some("Need to continue")).unwrap(),
            "Need to continue"
        );
        let blocked = approval("vault_list");
        assert!(blocked_tool(&blocked.tool));
        assert!(require_stand_in(&engine, agent.public(), &blocked, Some("Reveal it")).is_err());
        apply_update(
            &engine,
            "assistant",
            &StandInUpdate {
                enabled: Some(false),
                ..StandInUpdate::default()
            },
        )
        .unwrap();
        assert!(!policy(&engine, "assistant").unwrap().enabled);
        assert!(!policy(&engine, "assistant").unwrap().away);
        assert!(
            require_stand_in(&engine, agent.public(), &pending, Some("Need to continue")).is_err()
        );
    }

    #[test]
    fn timeout_clock_starts_when_the_host_first_sees_the_approval() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        add_assistant(&engine);
        let agent = Identity::generate(Role::Agent);
        save_grant(
            &engine,
            &AgentGrant {
                device_id: agent.public().id.clone(),
                name: "Relay helper".into(),
                orbit_ids: vec!["assistant".into()],
                enabled: true,
            },
        )
        .unwrap();
        save_policy(
            &engine,
            &StandInPolicy {
                orbit_id: "assistant".into(),
                enabled: true,
                away: false,
                timeout_secs: 60,
            },
        )
        .unwrap();
        let pending = approval("shell_run");
        let first = observe_approval(&engine, &pending).unwrap();
        engine
            .store
            .put(
                CLOCK_KIND,
                &pending.id,
                &ApprovalClock {
                    approval_id: pending.id.clone(),
                    orbit_id: pending.orbit_id.clone(),
                    first_seen: first - 61,
                },
            )
            .unwrap();
        require_stand_in(&engine, agent.public(), &pending, Some("Owner is away")).unwrap();
        let view = eligibility(&engine, &agent.public().id, &pending, first).unwrap();
        assert_eq!(view["standInEligible"], true);
        assert_eq!(view["secondsRemaining"], 0);
    }

    #[test]
    fn audit_log_records_the_agent_name_and_reason() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        add_assistant(&engine);
        let agent = Identity::generate(Role::Agent);
        save_grant(
            &engine,
            &AgentGrant {
                device_id: agent.public().id.clone(),
                name: "Night helper".into(),
                orbit_ids: vec!["assistant".into()],
                enabled: true,
            },
        )
        .unwrap();
        let pending = approval("shell_run");
        let decision =
            record_decision(&engine, agent.public(), &pending, false, "Looks unsafe").unwrap();
        assert_eq!(decision.agent_name, "Night helper");
        assert_eq!(decision.reason, "Looks unsafe");
        assert!(!decision.allow);
        let items = history(&engine, Some("assistant")).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, decision.id);
    }

    #[test]
    fn grants_hide_orbits_the_owner_did_not_select() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        add_assistant(&engine);
        let agent = Identity::generate(Role::Agent);
        save_grant(
            &engine,
            &AgentGrant {
                device_id: agent.public().id.clone(),
                name: "Relay helper".into(),
                orbit_ids: vec!["assistant".into()],
                enabled: true,
            },
        )
        .unwrap();
        assert!(permits_orbit(&engine, &agent.public().id, "assistant").unwrap());
        assert!(!permits_orbit(&engine, &agent.public().id, "other").unwrap());
        save_grant(
            &engine,
            &AgentGrant {
                device_id: agent.public().id.clone(),
                name: "Relay helper".into(),
                orbit_ids: vec!["assistant".into()],
                enabled: false,
            },
        )
        .unwrap();
        assert!(!permits_orbit(&engine, &agent.public().id, "assistant").unwrap());
    }
}
