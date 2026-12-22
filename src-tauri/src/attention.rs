use crate::{engine::Engine, model::*};

const MAX_ATTENTION_ITEMS: usize = 64;

// Only consider a short opening sentence deliberately written for display.
// Prefer a generic alert to showing truncated code, paths or credentials.
fn opening_sentence(reply: &str) -> Option<&str> {
    let line = reply
        .trim_start()
        .lines()
        .next()?
        .trim_start_matches(['*', '#', ' ']);
    let mut chars = line.char_indices().peekable();
    let mut digits = 0;
    for _ in 0..96 {
        let (index, ch) = chars.next()?;
        if ch.is_numeric() {
            digits += 1;
        }
        if digits >= 4 || !(ch.is_alphanumeric() || " ,'-–—’().!?。！？".contains(ch)) {
            return None;
        }
        if ".!?。！？".contains(ch) {
            if chars
                .peek()
                .is_some_and(|(_, c)| !c.is_whitespace() && *c != '*')
            {
                return None;
            }
            let sentence = &line[..index + ch.len_utf8()];
            let lower = sentence.to_lowercase();
            if sentence
                .split_whitespace()
                .any(|word| word.chars().count() > 24)
                || [
                    "password",
                    "passcode",
                    "token",
                    "secret",
                    "credential",
                    "key",
                    "pin ",
                    "code is",
                    "bearer",
                ]
                .iter()
                .any(|term| lower.contains(term))
                || !sentence.chars().any(char::is_alphabetic)
            {
                return None;
            }
            return Some(sentence);
        }
    }
    None
}

pub(crate) fn approval_title(tool: &str) -> &'static str {
    match tool {
        "browser_handoff" => "Finish a step in Chrome on the Sprite’s computer.",
        "browser_mixed_content" => "Review a page that mixes HTTPS and HTTP.",
        "shell_run" => "Review a shell command before it runs.",
        "risky_command" => "Review a risky command before it runs.",
        "memory_save" => "Review a memory before saving it.",
        "files_write" => "Review a proposed file change.",
        "pull_from_user_home" => "Review a request to share files.",
        name if name.starts_with("browser_") => "Review a browser action.",
        name if name.starts_with("mcp__") => "Review an MCP tool request.",
        _ => "Permission needed to continue.",
    }
}

#[derive(Default)]
pub(crate) struct AttentionQueue {
    items: Vec<AttentionItem>,
}

impl AttentionQueue {
    fn push(&mut self, item: AttentionItem) -> bool {
        if self.items.iter().any(|existing| existing.id == item.id) {
            return false;
        }
        let id = item.id.clone();
        if item.id.starts_with("preview:") {
            self.items
                .retain(|existing| !existing.id.starts_with("preview:"));
            self.items.insert(0, item);
        } else if item.kind == "approval" {
            let position = self
                .items
                .iter()
                .position(|entry| entry.kind != "approval")
                .unwrap_or(self.items.len());
            self.items.insert(position, item);
        } else {
            // Keep other threads until visibility has been checked. Repeated
            // updates in a thread replace its slot without moving the queue.
            if let Some(slot) = self.items.iter_mut().find(|existing| {
                existing.kind != "approval"
                    && !existing.id.starts_with("preview:")
                    && existing.sprite_id == item.sprite_id
                    && existing.conversation_id == item.conversation_id
            }) {
                *slot = item;
            } else {
                self.items.push(item);
            }
        }
        if self.items.len() > MAX_ATTENTION_ITEMS {
            // Keep approvals ahead of informational updates without an unbounded backlog.
            let position = self
                .items
                .iter()
                .position(|entry| entry.kind != "approval" && !entry.id.starts_with("preview:"))
                .unwrap_or(self.items.len() - 1);
            self.items.remove(position);
        }
        self.items.iter().any(|entry| entry.id == id)
    }

    fn retain(&mut self, keep: impl FnMut(&AttentionItem) -> bool) -> bool {
        let before = self.items.len();
        self.items.retain(keep);
        before != self.items.len()
    }

    fn presented(&self) -> Vec<AttentionItem> {
        grouped_notifications(&self.items, |item| (None, item))
    }

    fn dismiss(&mut self, id: &str) -> bool {
        if id.starts_with("preview:") {
            return self.retain(|item| item.id != id);
        }
        // A delayed click on an older update must not clear a newer one.
        let Some(current) = self.presented().into_iter().find(|item| item.id == id) else {
            return false;
        };
        self.retain(|item| item.id.starts_with("preview:") || item.sprite_id != current.sprite_id)
    }
}

impl Engine {
    pub(crate) fn completion_title(
        &self,
        result: &Result<String, String>,
        needs_input: bool,
    ) -> String {
        let Ok(reply) = result else {
            return "A task failed. Open Solar to review it.".into();
        };
        if let Some(sentence) = opening_sentence(reply)
            && let Ok(redactor) = self.vault.redactor()
        {
            let mut text = sentence.to_owned();
            redactor.scrub(&mut text);
            if text == sentence {
                return text;
            }
        }
        if needs_input {
            "I need your input to continue.".into()
        } else {
            "Your update is ready.".into()
        }
    }

    pub fn attention_items(&self) -> Result<Vec<AttentionItem>, String> {
        Ok(self
            .attention
            .lock()
            .map_err(|_| "Attention state unavailable")?
            .presented())
    }

    #[cfg(feature = "desktop")]
    pub(crate) fn thread_notices(&self) -> Result<Vec<AttentionItem>, String> {
        Ok(self
            .attention
            .lock()
            .map_err(|_| "Attention state unavailable")?
            .items
            .clone())
    }

    pub(crate) fn request_attention(&self, item: AttentionItem) -> Result<(), String> {
        let added = {
            let mut queue = self
                .attention
                .lock()
                .map_err(|_| "Attention state unavailable")?;
            if !self.orbit(&item.sprite_id)?.enabled {
                return Ok(());
            }
            queue.push(item.clone())
        };
        if added {
            if !item.id.starts_with("preview:") {
                let _ = self.attention_created.send(item);
            }
            self.attention_changed();
        }
        Ok(())
    }

    pub fn dismiss_attention(&self, id: &str) -> Result<(), String> {
        let removed = self
            .attention
            .lock()
            .map_err(|_| "Attention state unavailable")?
            .dismiss(id);
        if removed {
            self.attention_changed();
        }
        Ok(())
    }

    #[cfg(feature = "desktop")]
    pub(crate) fn consume_notices(
        &self,
        ids: &std::collections::HashSet<String>,
    ) -> Result<(), String> {
        if !ids.is_empty()
            && self
                .attention
                .lock()
                .map_err(|_| "Attention state unavailable")?
                .retain(|item| !ids.contains(&item.id))
        {
            self.attention_changed();
        }
        Ok(())
    }

    pub(crate) fn clear_approval_attention(&self, task_id: &str) {
        let removed = self
            .attention
            .lock()
            .map(|mut queue| {
                queue.retain(|item| item.task_id != task_id || item.kind != "approval")
            })
            .unwrap_or(false);
        if removed {
            self.attention_changed();
        }
    }

    pub(crate) fn clear_orbit_attention(&self, sprite_id: &str) {
        let removed = self
            .attention
            .lock()
            .map(|mut queue| queue.retain(|item| item.sprite_id != sprite_id))
            .unwrap_or(false);
        if removed {
            self.attention_changed();
        }
    }

    pub(crate) fn clear_thread_attention(&self, conversation_id: &str) {
        if self
            .attention
            .lock()
            .is_ok_and(|mut queue| queue.retain(|item| item.conversation_id != conversation_id))
        {
            self.attention_changed();
        }
    }

    fn attention_changed(&self) {
        let _ = self.events.send(AppEvent::Attention);
        self.changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summaries_are_bounded_and_omit_details_unsuitable_for_a_lock_screen() {
        assert_eq!(
            opening_sentence("**Tests passed.**\nHere are the details."),
            Some("Tests passed.")
        );
        assert_eq!(
            opening_sentence("Which draft should I publish? More details."),
            Some("Which draft should I publish?")
        );
        assert_eq!(
            opening_sentence("La révision est terminée."),
            Some("La révision est terminée.")
        );
        for reply in [
            "",
            "A password is ready.",
            "Email me@example.com.",
            "Visit example.org.",
            "See /tmp/file.",
            "Use 123456.",
            "A\u{202e}B.",
            "Arbitrary output without a sentence",
            "```json\n{}",
            &format!("{}.", "word ".repeat(30)),
        ] {
            assert!(opening_sentence(reply).is_none());
        }
    }

    fn item(id: &str, kind: &str) -> AttentionItem {
        AttentionItem {
            id: id.into(),
            sprite_id: "assistant".into(),
            task_id: "task".into(),
            conversation_id: "chat".into(),
            kind: kind.into(),
            title: "Needs attention".into(),
            created_at: now(),
        }
    }

    #[test]
    fn approvals_take_priority_without_reordering_other_approvals() {
        let mut queue = AttentionQueue::default();
        queue.push(item("complete", "message"));
        queue.push(item("approval-1", "approval"));
        queue.push(item("failure", "failed"));
        queue.push(item("approval-2", "approval"));
        assert_eq!(
            queue
                .items
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["approval-1", "approval-2", "failure"]
        );
        assert_eq!(queue.presented().len(), 1);
        assert_eq!(queue.presented()[0].id, "approval-1");
        assert!(!queue.push(item("approval-1", "approval")));
    }

    #[test]
    fn replacement_is_per_sprite_and_a_stale_tap_cannot_dismiss_a_new_update() {
        let mut queue = AttentionQueue::default();
        for n in 0..200 {
            queue.push(item(&format!("task:{n}"), "message"));
        }
        assert_eq!(queue.items.len(), 1);
        let mut other_thread = item("task:another", "message");
        other_thread.conversation_id = "another".into();
        queue.push(other_thread);
        assert_eq!(queue.presented().len(), 1);
        assert_eq!(queue.presented()[0].id, "task:another");
        assert!(!queue.dismiss("task:199"));
        assert!(queue.dismiss("task:another"));
        assert!(queue.items.is_empty());
    }

    #[test]
    fn backlog_is_bounded_and_keeps_pending_approvals() {
        let mut queue = AttentionQueue::default();
        queue.push(item("approval", "approval"));
        for index in 0..200 {
            let mut update = item(&format!("message-{index}"), "message");
            update.sprite_id = format!("sprite-{index}");
            queue.push(update);
        }
        assert_eq!(queue.items.len(), MAX_ATTENTION_ITEMS);
        assert_eq!(queue.items[0].id, "approval");
        assert_eq!(queue.items.last().unwrap().id, "message-199");
    }

    #[test]
    fn auditioning_another_orbit_replaces_only_the_previous_preview() {
        let mut queue = AttentionQueue::default();
        queue.push(item("approval", "approval"));
        queue.push(item("preview:one", "message"));
        queue.push(item("preview:two", "message"));
        assert_eq!(
            queue
                .items
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["preview:two", "approval"]
        );
    }

    #[test]
    fn dismissing_an_alert_never_approves_a_tool() {
        let temp = tempfile::tempdir().unwrap();
        let engine = Engine::open(temp.path().into()).unwrap();
        crate::test_support::add_assistant(&engine);
        let (sender, mut receiver) = tokio::sync::oneshot::channel();
        let approval = Approval {
            id: "a".into(),
            task_id: "task".into(),
            sprite_id: "assistant".into(),
            tool: "shell_run".into(),
            arguments: serde_json::json!({}),
        };
        engine
            .approvals
            .lock()
            .unwrap()
            .insert("a".into(), (approval, sender));
        engine
            .request_attention(item("approval:a", "approval"))
            .unwrap();
        engine.dismiss_attention("approval:a").unwrap();
        assert!(engine.attention_items().unwrap().is_empty());
        assert_eq!(engine.approvals.lock().unwrap().len(), 1);
        assert!(matches!(
            receiver.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ));
    }

    #[test]
    fn finishing_an_approval_removes_only_its_alert() {
        let temp = tempfile::tempdir().unwrap();
        let engine = Engine::open(temp.path().into()).unwrap();
        crate::test_support::add_assistant(&engine);
        engine
            .request_attention(item("approval:a", "approval"))
            .unwrap();
        engine
            .request_attention(item("finished", "message"))
            .unwrap();
        engine.clear_approval_attention("task");
        assert_eq!(engine.attention_items().unwrap()[0].id, "finished");
    }

    #[test]
    fn old_settings_gain_short_chime_defaults() {
        let settings: Settings = serde_json::from_str(r#"{"desktopEnabled":true,"reducedMotion":false,"maxConcurrent":2,"experimentalClaude":false}"#).unwrap();
        assert!(settings.attention_sound);
        assert_eq!(settings.attention_volume, 0.35);
    }
}
