//! Admission order and steering ownership share one lock. Taking an empty inbox
//! at the final boundary closes it, so a racing send always has one destination.
use crate::model::{Message, Task};
use std::collections::{HashMap, VecDeque};
use tokio::sync::watch;

#[derive(Default)]
pub(crate) struct ChatSchedule {
    queues: HashMap<String, VecDeque<(String, watch::Sender<bool>)>>,
    workers: HashMap<String, String>,
    recipients: HashMap<String, Recipient>,
}

pub(super) struct Recipient {
    pub(super) task_id: String,
    pub(super) sprite_id: String,
    inputs: Vec<Message>,
    pending: watch::Sender<bool>,
}

impl Recipient {
    pub(super) fn push(&mut self, message: Message) {
        self.inputs.push(message);
        self.pending.send_replace(true);
    }
}

impl ChatSchedule {
    pub(super) fn busy(&self, sprite_id: &str) -> bool {
        self.queues.contains_key(sprite_id) || self.workers.values().any(|id| id == sprite_id)
    }

    pub(super) fn enqueue(&mut self, task: &Task, ready: bool) {
        let queue = self.queues.entry(task.sprite_id.clone()).or_default();
        let (tx, _) = watch::channel(queue.is_empty());
        queue.push_back((task.id.clone(), tx));
        if ready {
            self.activate(task, true);
        }
    }

    pub(super) fn admission(&self, task: &Task) -> Option<watch::Receiver<bool>> {
        self.queues
            .get(&task.sprite_id)?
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
                });
        }
    }

    pub(super) fn recipient(&mut self, conversation: &str, sprite: &str) -> Option<&mut Recipient> {
        self.recipients
            .get_mut(conversation)
            .filter(|r| r.sprite_id == sprite)
    }

    fn for_task(&self, task: &Task) -> Option<&Recipient> {
        self.recipients
            .get(&task.conversation_id)
            .filter(|r| r.task_id == task.id)
    }

    pub(super) fn pending(&self, task: &Task) -> bool {
        self.for_task(task).is_some_and(|r| !r.inputs.is_empty())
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
        if let Some(queue) = self.queues.get_mut(&task.sprite_id) {
            queue.retain(|(id, _)| id != &task.id);
            if let Some((_, head)) = queue.front() {
                head.send_replace(true);
            } else {
                self.queues.remove(&task.sprite_id);
            }
        }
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
        assert!(schedule.recipient("a", "specialist").is_none());
        schedule.recipient("a", "sprite").unwrap().push(steer("1"));
        schedule.recipient("a", "sprite").unwrap().push(steer("2"));
        assert!(schedule.take(&other, true).is_empty());
        let drained = schedule.take(&first, true);
        assert_eq!(
            drained.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["1", "2"]
        );
        assert!(!schedule.pending(&first));
        // A send between two checks remains owned by the same run.
        schedule.recipient("a", "sprite").unwrap().push(steer("3"));
        assert_eq!(schedule.take(&first, true)[0].id, "3");
        assert!(schedule.take(&first, true).is_empty());
        assert!(schedule.recipient("a", "sprite").is_none());
        schedule.finish(&first);
        assert!(*schedule.admission(&next).unwrap().borrow());
        schedule.activate(&next, true);
        assert_eq!(schedule.recipient("a", "sprite").unwrap().task_id, "next");
    }

    #[test]
    fn busy_chat_cancelled_middle_ticket_does_not_release_the_tail_early() {
        let mut schedule = ChatSchedule::default();
        let a = task("first", "a");
        let b = task("second", "b");
        let c = task("third", "c");
        schedule.enqueue(&a, true);
        schedule.enqueue(&b, false);
        schedule.enqueue(&c, false);
        assert!(!*schedule.admission(&c).unwrap().borrow());
        schedule.finish(&b);
        assert!(!*schedule.admission(&c).unwrap().borrow());
        schedule.finish(&a);
        assert!(*schedule.admission(&c).unwrap().borrow());
        schedule.finish(&c);
        assert!(!schedule.busy("sprite"));
    }
}
