//! Recent chats and messages of one live session, with a fixed ceiling.
//! The database holds the full history; this only answers "what is recent".

use std::collections::{HashMap, VecDeque};

use super::super::{Chat, InboundEvent, Message};

const MESSAGES_PER_CHAT: usize = 100;
const CHATS: usize = 1_000;

#[derive(Default)]
pub(crate) struct ChatCache {
    chats: HashMap<String, (Chat, VecDeque<Message>)>,
    /// Chat ids, least recently active first.
    order: VecDeque<String>,
}

impl ChatCache {
    pub(crate) fn record(&mut self, event: InboundEvent) {
        if self.knows(&event.chat_id, &event.message_id) {
            return;
        }
        let chat = self.chat(&event.chat_id);
        // A message we sent carries our own name, not the contact's.
        if !event.from_me && event.push_name.is_some() {
            chat.name = event.push_name;
        }
        chat.unread_count = Some(if event.from_me {
            0
        } else {
            chat.unread_count.unwrap_or(0) + 1
        });
        self.push(Message {
            id: event.message_id,
            chat_id: event.chat_id,
            from_me: event.from_me,
            text: event.text,
            timestamp: event.timestamp,
        });
    }

    pub(crate) fn push(&mut self, message: Message) {
        if self.knows(&message.chat_id, &message.id) {
            return;
        }
        self.chat(&message.chat_id);
        if let Some((_, messages)) = self.chats.get_mut(&message.chat_id) {
            if messages.len() == MESSAGES_PER_CHAT {
                messages.pop_front();
            }
            messages.push_back(message);
        }
    }

    pub(crate) fn edit(&mut self, chat_id: &str, message_id: &str, text: &str) {
        let messages = self.chats.get_mut(chat_id).map(|(_, messages)| messages);
        for message in messages.into_iter().flatten() {
            if message.id == message_id {
                message.text = Some(text.to_string());
            }
        }
    }

    pub(crate) fn remove(&mut self, chat_id: &str, message_id: &str) {
        if let Some((_, messages)) = self.chats.get_mut(chat_id) {
            messages.retain(|message| message.id != message_id);
        }
    }

    /// WhatsApp repeats a message whose acknowledgement was lost.
    fn knows(&self, chat_id: &str, message_id: &str) -> bool {
        self.chats
            .get(chat_id)
            .is_some_and(|(_, messages)| messages.iter().any(|known| known.id == message_id))
    }

    pub(crate) fn put_chat(&mut self, chat: Chat) {
        let id = chat.remote_jid.clone();
        *self.chat(&id) = chat;
    }

    pub(crate) fn chats(&self) -> Vec<Chat> {
        let newest_first = self.order.iter().rev();
        newest_first
            .filter_map(|id| self.chats.get(id).map(|(chat, _)| chat.clone()))
            .collect()
    }

    pub(crate) fn messages(&self, chat_id: &str) -> Vec<Message> {
        let messages = self.chats.get(chat_id).map(|(_, messages)| messages);
        messages.into_iter().flatten().cloned().collect()
    }

    /// The chat, created if new, marked as the most recently active.
    fn chat(&mut self, chat_id: &str) -> &mut Chat {
        if let Some(at) = self.order.iter().position(|id| id == chat_id) {
            self.order.remove(at);
        } else if self.order.len() == CHATS {
            if let Some(oldest) = self.order.pop_front() {
                self.chats.remove(&oldest);
            }
        }
        self.order.push_back(chat_id.to_string());
        let entry = self.chats.entry(chat_id.to_string()).or_insert_with(|| {
            let chat = Chat {
                remote_jid: chat_id.to_string(),
                name: None,
                unread_count: Some(0),
            };
            (chat, VecDeque::new())
        });
        &mut entry.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(chat: usize, n: usize) -> InboundEvent {
        InboundEvent {
            message_id: format!("m-{n}"),
            chat_id: format!("{chat}@s.whatsapp.net"),
            from_me: false,
            push_name: Some("Ada".into()),
            text: Some("hello".into()),
            timestamp: Some(1),
            content: Default::default(),
        }
    }

    #[test]
    fn memory_is_capped_per_chat_and_in_total() {
        let mut cache = ChatCache::default();
        for n in 0..MESSAGES_PER_CHAT + 50 {
            cache.record(event(0, n));
        }
        let messages = cache.messages("0@s.whatsapp.net");
        assert_eq!(messages.len(), MESSAGES_PER_CHAT);
        assert_eq!(messages[0].id, "m-50", "the oldest go first");
        for chat in 0..CHATS + 10 {
            cache.record(event(chat, 0));
        }
        assert_eq!(cache.chats().len(), CHATS);
        assert!(cache.messages("5@s.whatsapp.net").is_empty());
    }

    #[test]
    fn repeated_message_is_kept_once() {
        let mut cache = ChatCache::default();
        cache.record(event(1, 7));
        cache.record(event(1, 7));
        assert_eq!(cache.messages("1@s.whatsapp.net").len(), 1);
        assert_eq!(cache.chats()[0].unread_count, Some(1));
    }
}
