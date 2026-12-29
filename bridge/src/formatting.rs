use crate::models::{BridgeEvent, BridgeEventType};

const DISCORD_MAX_MESSAGE_LEN: usize = 2000;

pub fn escape_markdown(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        if matches!(
            ch,
            '\\' | '`'
                | '*'
                | '_'
                | '{'
                | '}'
                | '['
                | ']'
                | '('
                | ')'
                | '#'
                | '+'
                | '-'
                | '.'
                | '!'
                | '|'
                | '>'
        ) {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

pub fn format_channel_name(event: &BridgeEvent) -> String {
    if let Some(name) = event
        .channel
        .name
        .as_deref()
        .filter(|name| !name.is_empty())
    {
        format!("#{}", escape_markdown(name))
    } else {
        let channel_id = event
            .channel
            .id
            .as_deref()
            .filter(|id| !id.is_empty())
            .unwrap_or("unknown-channel");
        format!("channel {}", escape_markdown(channel_id))
    }
}

pub fn format_user_name(event: &BridgeEvent) -> String {
    if let Some(username) = event
        .user
        .username
        .as_deref()
        .filter(|username| !username.is_empty())
    {
        escape_markdown(username)
    } else {
        let user_id = event
            .user
            .id
            .as_deref()
            .filter(|id| !id.is_empty())
            .unwrap_or("unknown-user");
        format!("user {}", escape_markdown(user_id))
    }
}

pub fn format_event_message(event: &BridgeEvent) -> String {
    let safe_user = format_user_name(event);
    let safe_channel = format_channel_name(event);

    let message = match event.event_type {
        BridgeEventType::CallJoined => format!("{safe_user} has joined call in {safe_channel}"),
        BridgeEventType::CallLeft => format!("{safe_user} has left call in {safe_channel}"),
    };
    truncate_discord_message(message)
}

pub fn format_call_ended_message(event: &BridgeEvent) -> String {
    truncate_discord_message(format!("Call in {} has ended", format_channel_name(event)))
}

fn truncate_discord_message(message: String) -> String {
    if message.chars().count() <= DISCORD_MAX_MESSAGE_LEN {
        return message;
    }
    let mut truncated: String = message.chars().take(DISCORD_MAX_MESSAGE_LEN - 1).collect();
    truncated.push('…');
    truncated
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{BridgeResolvedChannel, BridgeResolvedUser};

    #[test]
    fn formats_join_event() {
        let event = BridgeEvent {
            event_type: BridgeEventType::CallJoined,
            occurred_at: None,
            user: BridgeResolvedUser {
                id: Some("user-1".to_string()),
                username: Some("alice".to_string()),
            },
            channel: BridgeResolvedChannel {
                id: Some("channel-1".to_string()),
                name: Some("main".to_string()),
                is_voice: Some(true),
            },
        };
        assert_eq!(
            format_event_message(&event),
            "alice has joined call in #main"
        );
    }

    #[test]
    fn uses_fallbacks_for_missing_metadata() {
        let event = BridgeEvent {
            event_type: BridgeEventType::CallLeft,
            occurred_at: None,
            user: BridgeResolvedUser {
                id: Some("user1".to_string()),
                username: None,
            },
            channel: BridgeResolvedChannel {
                id: Some("channel1".to_string()),
                name: None,
                is_voice: None,
            },
        };
        assert_eq!(
            format_event_message(&event),
            "user user1 has left call in channel channel1"
        );
    }

    #[test]
    fn formats_call_ended_message_with_escaped_markdown() {
        let event = BridgeEvent {
            event_type: BridgeEventType::CallLeft,
            occurred_at: None,
            user: BridgeResolvedUser::default(),
            channel: BridgeResolvedChannel {
                id: Some("channel-1".to_string()),
                name: Some("voice_room*1".to_string()),
                is_voice: Some(true),
            },
        };
        assert_eq!(
            format_call_ended_message(&event),
            r"Call in #voice\_room\*1 has ended"
        );
    }
}
