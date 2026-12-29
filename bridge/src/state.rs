use crate::formatting::{format_call_ended_message, format_event_message};
use crate::models::{BridgeEvent, BridgeEventType};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallStateTransition {
    AddParticipant { channel_id: String, user_id: String },
    RemoveParticipant { channel_id: String, user_id: String },
    NoOp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallEventPlan {
    pub messages: Vec<String>,
    pub transition: CallStateTransition,
}

#[derive(Debug, Default)]
pub struct CallStateTracker {
    participants_by_channel: HashMap<String, HashSet<String>>,
}

impl CallStateTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Computes outgoing Discord messages and the pending state transition
    /// without mutating internal state. Call [`Self::commit`] only after
    /// Discord accepts the messages so retries do not lose call-ended events.
    pub fn plan_event(&self, event: &BridgeEvent) -> CallEventPlan {
        let mut messages = vec![format_event_message(event)];
        let channel_id = event
            .channel
            .id
            .as_deref()
            .filter(|id| !id.is_empty())
            .unwrap_or("unknown-channel")
            .to_string();
        let user_id = event
            .user
            .id
            .as_deref()
            .filter(|id| !id.is_empty())
            .unwrap_or("unknown-user")
            .to_string();

        let transition = match event.event_type {
            BridgeEventType::CallJoined => CallStateTransition::AddParticipant {
                channel_id,
                user_id,
            },
            BridgeEventType::CallLeft => {
                match self.participants_by_channel.get(&channel_id) {
                    Some(participants) if participants.contains(&user_id) => {
                        if participants.len() == 1 {
                            messages.push(format_call_ended_message(event));
                        }
                        CallStateTransition::RemoveParticipant {
                            channel_id,
                            user_id,
                        }
                    }
                    _ => CallStateTransition::NoOp,
                }
            }
        };

        CallEventPlan {
            messages,
            transition,
        }
    }

    pub fn commit(&mut self, transition: CallStateTransition) {
        match transition {
            CallStateTransition::AddParticipant {
                channel_id,
                user_id,
            } => {
                self.participants_by_channel
                    .entry(channel_id)
                    .or_default()
                    .insert(user_id);
            }
            CallStateTransition::RemoveParticipant {
                channel_id,
                user_id,
            } => {
                if let Some(participants) = self.participants_by_channel.get_mut(&channel_id) {
                    participants.remove(&user_id);
                    if participants.is_empty() {
                        self.participants_by_channel.remove(&channel_id);
                    }
                }
            }
            CallStateTransition::NoOp => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{BridgeResolvedChannel, BridgeResolvedUser};

    fn make_event(event_type: BridgeEventType, user_id: &str, username: &str) -> BridgeEvent {
        BridgeEvent {
            event_type,
            occurred_at: None,
            user: BridgeResolvedUser {
                id: Some(user_id.to_string()),
                username: Some(username.to_string()),
            },
            channel: BridgeResolvedChannel {
                id: Some("channel-1".to_string()),
                name: Some("main".to_string()),
                is_voice: Some(true),
            },
        }
    }

    #[test]
    fn sends_call_ended_when_last_participant_leaves() {
        let mut tracker = CallStateTracker::new();

        let join_plan = tracker.plan_event(&make_event(
            BridgeEventType::CallJoined,
            "user-1",
            "alice",
        ));
        assert_eq!(join_plan.messages, vec!["alice has joined call in #main"]);
        tracker.commit(join_plan.transition);

        let leave_plan = tracker.plan_event(&make_event(
            BridgeEventType::CallLeft,
            "user-1",
            "alice",
        ));
        assert_eq!(
            leave_plan.messages,
            vec![
                "alice has left call in #main",
                "Call in #main has ended",
            ]
        );
        tracker.commit(leave_plan.transition);
    }

    #[test]
    fn does_not_send_call_ended_when_other_participants_remain() {
        let mut tracker = CallStateTracker::new();

        let plan = tracker.plan_event(&make_event(BridgeEventType::CallJoined, "user-1", "alice"));
        tracker.commit(plan.transition);
        let plan = tracker.plan_event(&make_event(BridgeEventType::CallJoined, "user-2", "bob"));
        tracker.commit(plan.transition);

        let leave_plan = tracker.plan_event(&make_event(
            BridgeEventType::CallLeft,
            "user-1",
            "alice",
        ));
        assert_eq!(leave_plan.messages, vec!["alice has left call in #main"]);
        tracker.commit(leave_plan.transition);
    }

    #[test]
    fn does_not_send_call_ended_for_untracked_leave() {
        let tracker = CallStateTracker::new();
        let leave_plan = tracker.plan_event(&make_event(
            BridgeEventType::CallLeft,
            "user-1",
            "alice",
        ));
        assert_eq!(leave_plan.messages, vec!["alice has left call in #main"]);
        assert_eq!(leave_plan.transition, CallStateTransition::NoOp);
    }

    #[test]
    fn uncommitted_leave_still_emits_call_ended_on_retry() {
        let mut tracker = CallStateTracker::new();

        let join_plan = tracker.plan_event(&make_event(
            BridgeEventType::CallJoined,
            "user-1",
            "alice",
        ));
        tracker.commit(join_plan.transition);

        let first_attempt = tracker.plan_event(&make_event(
            BridgeEventType::CallLeft,
            "user-1",
            "alice",
        ));
        assert_eq!(first_attempt.messages.len(), 2);
        // Simulate delivery failure: do not commit first_attempt.

        let retry_attempt = tracker.plan_event(&make_event(
            BridgeEventType::CallLeft,
            "user-1",
            "alice",
        ));
        assert_eq!(
            retry_attempt.messages,
            vec![
                "alice has left call in #main",
                "Call in #main has ended",
            ]
        );
    }
}
