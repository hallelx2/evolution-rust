//! Messages from native sessions take the same path as webhooks: stored once,
//! queued for subscribers, and only then acknowledged to WhatsApp.

use std::sync::Arc;

use async_trait::async_trait;
use evolution_core::{InboundEvent, InboundSink, NewInboundMessage, SinkError, Store};
use futures_util::future::try_join_all;
use serde_json::json;
use tokio::sync::Notify;

pub(crate) struct StoreSink {
    pub(crate) store: Store,
    pub(crate) deliveries: Arc<Notify>,
    pub(crate) automations: Arc<Notify>,
}

#[async_trait]
impl InboundSink for StoreSink {
    async fn store(&self, instance_name: &str, events: &[InboundEvent]) -> Result<(), SinkError> {
        let instance = self.store.instance_by_engine_name(instance_name).await?;
        // Queued in order, committed together.
        try_join_all(events.iter().map(|event| {
            self.store.insert_inbound_message(NewInboundMessage {
                instance: instance.clone(),
                provider_message_id: event.message_id.clone(),
                chat_id: event.chat_id.clone(),
                from_me: event.from_me,
                push_name: event.push_name.clone(),
                text: event.text.clone(),
                content: event.content.clone(),
                message_timestamp: event.timestamp,
                payload: json!({ "source": "whatsapp-rust" }),
                payload_json: None,
            })
        }))
        .await?;
        self.deliveries.notify_one();
        self.automations.notify_one();
        Ok(())
    }
}
