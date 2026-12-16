//! Admission order and steering ownership share one lock. Taking an empty inbox
//! at the final boundary closes it, so a racing send always has one destination.
use crate::model::{Message, Task};
use std::collections::{HashMap, VecDeque};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

pub(crate) struct ChatSchedule {
    queues: HashMap<String, VecDeque<(String, watch::Sender<bool>)>>,
    teams: HashMap<String, VecDeque<(String, bool)>>,
    workers: HashMap<String, String>,
    recipients: HashMap<String, Recipient>,
    availability: watch::Sender<()>,
}

impl Default for ChatSchedule {
    fn default() -> Self {
        Self {
            queues: HashMap::new(),
            teams: HashMap::new(),
            workers: HashMap::new(),
            recipients: HashMap::new(),
            availability: watch::channel(()).0,
        }
    }
}

pub(super) struct Recipient {
    pub(super) task_id: String,
    pub(super) sprite_id: String,
    inputs: Vec<Message>,
    pending: watch::Sender<bool>,
    active_tool: Option<CancellationToken>,
}

impl Recipient {
    pub(super) fn push(&mut self, message: Message) {
        self.inputs.push(message);
        // Queue never enters this inbox. Interrupt only the receiver's current
        // tool, keeping the run available to process the new instruction.
        if let Some(token) = self.active_tool.take() {
            token.cancel();
        }
        self.pending.send_replace(true);
    }
}

impl ChatSchedule {
    pub(super) fn sprite_working(&self, sprite_id: &str) -> bool {
        self.workers.values().any(|id| id == sprite_id)
    }

    pub(super) fn thread_busy(&self, conversation_id: &str) -> bool {
        self.queues.contains_key(conversation_id)
    }

    pub(super) fn enqueue(&mut self, task: &Task, ready: bool) {
        let queue = self.queues.entry(task.conversation_id.clone()).or_default();
        let (tx, _) = watch::channel(queue.is_empty());
        queue.push_back((task.id.clone(), tx));
        if ready {
            self.activate(task, true);
        }
    }

    pub(super) fn newer_input(&self, task: &Task) -> bool {
        self.queues
            .get(&task.conversation_id)
            .is_some_and(|q| q.iter().any(|(id, _)| id != &task.id))
            || self
                .teams
                .get(&task.conversation_id)
                .is_some_and(|q| q.iter().any(|(id, _)| id != &task.id))
    }

    pub(super) fn team_busy(&self, conversation: &str) -> bool {
        self.teams.contains_key(conversation)
    }

    pub(super) fn enqueue_team(&mut self, task: &Task, pinned: bool, ready: bool) {
        self.teams
            .entry(task.conversation_id.clone())
            .or_default()
            .push_back((task.id.clone(), pinned));
        if ready {
            self.enqueue(task, true);
        }
    }

    pub(super) fn assigned(&self, task: &Task) -> bool {
        self.workers.contains_key(&task.id)
    }

    /// Waiting Team messages reserve their transcript position before reserving a Sprite.
    pub(super) fn next_team_turn(&self, task: &Task) -> Option<bool> {
        let (id, pinned) = self.teams.get(&task.conversation_id)?.front()?;
        (id == &task.id).then_some(*pinned)
    }

    pub(crate) fn awaiting_unaddressed_team_turn(&self, task: &Task) -> bool {
        !self.assigned(task)
            && self
                .teams
                .get(&task.conversation_id)
                .is_some_and(|queue| queue.iter().any(|(id, pinned)| id == &task.id && !pinned))
    }

    pub(super) fn availability(&self) -> watch::Receiver<()> {
        self.availability.subscribe()
    }

    pub(super) fn admission(&self, task: &Task) -> Option<watch::Receiver<bool>> {
        self.queues
            .get(&task.conversation_id)?
            .iter()
            .find(|(id, _)| id == &task.id)
            .map(|(_, ready)| ready.subscribe())
    }

    pub(super) fn activate(&mut self, task: &Task, receives_user_input: bool) {
        self.workers.insert(task.id.clone(), task.sprite_id.clone());
        if receives_user_input {
            self.recipients
                .entry(task.conversation_id.clone())
                .or_insert_with(|| Recipient {
                    task_id: task.id.clone(),
                    sprite_id: task.sprite_id.clone(),
                    inputs: vec![],
                    pending: watch::channel(false).0,
                    active_tool: None,
                });
        }
    }

    pub(super) fn recipient(
        &mut self,
        conversation: &str,
        sprite: Option<&str>,
    ) -> Option<&mut Recipient> {
        self.recipients
            .get_mut(conversation)
            .filter(|r| sprite.is_none_or(|id| r.sprite_id == id))
    }

    fn for_task(&self, task: &Task) -> Option<&Recipient> {
        self.recipients
            .get(&task.conversation_id)
            .filter(|r| r.task_id == task.id)
    }

    pub(super) fn pending(&self, task: &Task) -> bool {
        self.for_task(task).is_some_and(|r| !r.inputs.is_empty())
    }

    pub(super) fn set_active_tool(&mut self, task: &Task, token: Option<CancellationToken>) {
        if let Some(recipient) = self.recipients.get_mut(&task.conversation_id)
            && recipient.task_id == task.id
        {
            recipient.active_tool = token;
        }
    }

    pub(super) fn wake(&self, task: &Task) -> Option<watch::Receiver<bool>> {
        Some(self.for_task(task)?.pending.subscribe())
    }

    pub(super) fn take(&mut self, task: &Task, close_if_empty: bool) -> Vec<Message> {
        let Some(recipient) = self
            .recipients
            .get_mut(&task.conversation_id)
            .filter(|r| r.task_id == task.id)
        else {
            return vec![];
        };
        let inputs = std::mem::take(&mut recipient.inputs);
        if inputs.is_empty() && close_if_empty {
            self.recipients.remove(&task.conversation_id);
        } else {
            recipient.pending.send_replace(false);
        }
        inputs
    }

    pub(super) fn finish(&mut self, task: &Task) {
        self.close(task);
        self.workers.remove(&task.id);
        if let Some(queue) = self.queues.get_mut(&task.conversation_id) {
            queue.retain(|(id, _)| id != &task.id);
            if let Some((_, head)) = queue.front() {
                head.send_replace(true);
            } else {
                self.queues.remove(&task.conversation_id);
            }
        }
        if let Some(queue) = self.teams.get_mut(&task.conversation_id) {
            queue.retain(|(id, _)| id != &task.id);
            if queue.is_empty() {
                self.teams.remove(&task.conversation_id);
            }
        }
        self.availability.send_replace(());
    }

    pub(super) fn close(&mut self, task: &Task) {
        if self.for_task(task).is_some() {
            self.recipients.remove(&task.conversation_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str, thread: &str) -> Task {
        Task {
            id: id.into(),
            conversation_id: thread.into(),
            sprite_id: "sprite".into(),
            status: "queued".into(),
            summary: String::new(),
            error: None,
            created_at: String::new(),
            user_message_id: Some(format!("message-{id}")),
            can_resume: false,
            resumed_from_task_id: None,
            automatic_resume: false,
        }
    }

    fn steer(text: &str) -> Message {
        Message {
            id: text.into(),
            conversation_id: "a".into(),
            sprite_id: None,
            role: "user".into(),
            created_at: String::new(),
            content: text.into(),
            attachments: vec![],
            tool_activity: None,
            task_id: None,
        }
    }

    #[test]
    fn busy_chat_final_check_and_reopening_are_scoped_to_the_receiver() {
        let mut schedule = ChatSchedule::default();
        let first = task("first", "a");
        let next = task("next", "a");
        let mut other = task("other", "a");
        other.sprite_id = "specialist".into();
        schedule.enqueue(&first, true);
        schedule.enqueue(&next, false);
        schedule.activate(&other, false);
        assert!(schedule.recipient("a", Some("specialist")).is_none());
        schedule
            .recipient("a", Some("sprite"))
            .unwrap()
            .push(steer("1"));
        schedule.recipient("a", None).unwrap().push(steer("2"));
        assert!(schedule.take(&other, true).is_empty());
        let drained = schedule.take(&first, true);
        assert_eq!(
            drained.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["1", "2"]
        );
        assert!(!schedule.pending(&first));
        // A send between two checks remains owned by the same run.
        schedule
            .recipient("a", Some("sprite"))
            .unwrap()
            .push(steer("3"));
        assert_eq!(schedule.take(&first, true)[0].id, "3");
        assert!(schedule.take(&first, true).is_empty());
        assert!(schedule.recipient("a", Some("sprite")).is_none());
        schedule.finish(&first);
        assert!(*schedule.admission(&next).unwrap().borrow());
        schedule.activate(&next, true);
        assert_eq!(
            schedule.recipient("a", Some("sprite")).unwrap().task_id,
            "next"
        );
    }

    #[test]
    fn busy_chat_cancelled_middle_ticket_does_not_release_the_tail_early() {
        let mut schedule = ChatSchedule::default();
        let a = task("first", "a");
        let b = task("second", "a");
        let c = task("third", "a");
        let other = task("separate", "child");
        schedule.enqueue(&a, true);
        schedule.enqueue(&b, false);
        schedule.enqueue(&c, false);
        schedule.enqueue(&other, true);
        assert!(*schedule.admission(&other).unwrap().borrow());
        assert!(schedule.sprite_working("sprite"));
        assert!(!*schedule.admission(&c).unwrap().borrow());
        schedule.finish(&b);
        assert!(!*schedule.admission(&c).unwrap().borrow());
        schedule.finish(&a);
        assert!(*schedule.admission(&c).unwrap().borrow());
        schedule.finish(&c);
        assert!(!schedule.thread_busy("a"));
        assert!(schedule.thread_busy("child"));
        schedule.finish(&other);
        assert!(!schedule.sprite_working("sprite"));
    }
}
