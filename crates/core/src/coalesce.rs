use chrono::{DateTime, Utc};
use sqlx::SqlitePool;
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::error::{CoreError, Result};
use crate::ids::{InboundMessageId, InstanceId};
use crate::inbox::{
    inbound_from_row, queue_deliveries, InboundMessage, InsertInboundResult, NewInboundMessage,
};
use crate::models::AuditLog;
use crate::outreach::{utc_date_key, warmup_daily_cap};
use crate::store::{remember_inbound, InboundDedup};
use parking_lot::RwLock;
use std::sync::Arc;

pub(crate) const WRITE_QUEUE_CAPACITY: usize = 1024;
const WRITE_BATCH_MAX: usize = 256;

#[cfg(test)]
pub(crate) static COMMITS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub(crate) enum WriteOp {
    Inbound {
        incoming: Box<NewInboundMessage>,
        reply: oneshot::Sender<Result<InsertInboundResult>>,
    },
    Audit {
        entry: Box<AuditLog>,
        details_json: String,
        reply: oneshot::Sender<Result<AuditLog>>,
    },
    CountSend {
        instance_id: InstanceId,
        already_sent: bool,
        now: DateTime<Utc>,
        reply: oneshot::Sender<Result<bool>>,
    },
    #[cfg(test)]
    FailBatch { reply: oneshot::Sender<Result<()>> },
}

impl WriteOp {
    fn forces_transaction(&self) -> bool {
        // A message and its queued deliveries must land together.
        if matches!(self, Self::Inbound { .. }) {
            return true;
        }
        #[cfg(test)]
        {
            matches!(self, Self::FailBatch { .. })
        }
        #[cfg(not(test))]
        {
            false
        }
    }
}

pub(crate) fn spawn_writer(
    writer: SqlitePool,
    inbound_dedup: Arc<RwLock<InboundDedup>>,
    changes: broadcast::Sender<Option<InstanceId>>,
    mut rx: mpsc::Receiver<WriteOp>,
) {
    tokio::spawn(async move {
        while let Some(first) = rx.recv().await {
            let mut batch = Vec::with_capacity(8);
            batch.push(first);
            while batch.len() < WRITE_BATCH_MAX {
                match rx.try_recv() {
                    Ok(op) => batch.push(op),
                    Err(_) => break,
                }
            }
            commit_batch(&inbound_dedup, &changes, &writer, batch).await;
        }
    });
}

async fn commit_batch(
    inbound_dedup: &Arc<RwLock<InboundDedup>>,
    changes: &broadcast::Sender<Option<InstanceId>>,
    writer: &SqlitePool,
    batch: Vec<WriteOp>,
) {
    if let Ok(replies) = apply_batch(writer, &batch).await {
        for (op, reply) in batch.into_iter().zip(replies) {
            finish_ok(inbound_dedup, changes, op, reply);
        }
        return;
    }
    // Nothing from the batch was kept. Retry one by one so that a bad write
    // fails only its own caller.
    for op in batch {
        match apply_batch(writer, std::slice::from_ref(&op)).await {
            Ok(mut replies) => {
                if let Some(reply) = replies.pop() {
                    finish_ok(inbound_dedup, changes, op, reply);
                }
            }
            Err(err) => finish_err(op, &err.to_string()),
        }
    }
}

enum BatchReply {
    Inbound(InsertInboundResult),
    Audit(AuditLog),
    CountSend(bool),
}

fn finish_ok(
    inbound_dedup: &Arc<RwLock<InboundDedup>>,
    changes: &broadcast::Sender<Option<InstanceId>>,
    op: WriteOp,
    reply: BatchReply,
) {
    match (op, reply) {
        (WriteOp::Inbound { reply: tx, .. }, BatchReply::Inbound(value)) => {
            remember_inbound(inbound_dedup, &value.message);
            if value.inserted {
                // Fails only when nobody is listening.
                let _ = changes.send(Some(value.message.instance_id));
            }
            let _ = tx.send(Ok(value));
        }
        (WriteOp::Audit { reply: tx, .. }, BatchReply::Audit(value)) => {
            let _ = tx.send(Ok(value));
        }
        (WriteOp::CountSend { reply: tx, .. }, BatchReply::CountSend(value)) => {
            let _ = tx.send(Ok(value));
        }
        _ => {}
    }
}

fn finish_err(op: WriteOp, message: &str) {
    match op {
        WriteOp::Inbound { reply, .. } => {
            let _ = reply.send(Err(CoreError::Invalid(message.to_string())));
        }
        WriteOp::Audit { reply, .. } => {
            let _ = reply.send(Err(CoreError::Invalid(message.to_string())));
        }
        WriteOp::CountSend {
            instance_id, reply, ..
        } => {
            tracing::error!(%instance_id, "a send was not counted: {message}");
            let _ = reply.send(Err(CoreError::Invalid(message.to_string())));
        }
        #[cfg(test)]
        WriteOp::FailBatch { reply } => {
            let _ = reply.send(Err(CoreError::Invalid(message.to_string())));
        }
    }
}

async fn apply_batch(writer: &SqlitePool, batch: &[WriteOp]) -> Result<Vec<BatchReply>> {
    let mut conn = writer.acquire().await?;
    let use_txn = batch.len() > 1 || batch.iter().any(WriteOp::forces_transaction);
    if use_txn {
        sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await?;
    }

    let mut replies = Vec::with_capacity(batch.len());
    let apply_result = async {
        for op in batch {
            match op {
                WriteOp::Inbound { incoming, .. } => {
                    replies.push(BatchReply::Inbound(
                        apply_inbound(&mut conn, (**incoming).clone()).await?,
                    ));
                }
                WriteOp::Audit {
                    entry,
                    details_json,
                    ..
                } => {
                    apply_audit(&mut conn, entry, details_json).await?;
                    replies.push(BatchReply::Audit((**entry).clone()));
                }
                WriteOp::CountSend {
                    instance_id,
                    already_sent,
                    now,
                    ..
                } => {
                    let counted =
                        apply_count_send(&mut conn, *instance_id, *already_sent, *now).await?;
                    replies.push(BatchReply::CountSend(counted));
                }
                #[cfg(test)]
                WriteOp::FailBatch { .. } => {
                    return Err(CoreError::Invalid("injected coalescer failure".into()));
                }
            }
        }
        Ok(())
    }
    .await;

    match apply_result {
        Ok(()) => {
            #[cfg(test)]
            COMMITS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if use_txn {
                if let Err(err) = sqlx::query("COMMIT").execute(&mut *conn).await {
                    let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                    return Err(err.into());
                }
            }
            Ok(replies)
        }
        Err(err) => {
            if use_txn {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
            }
            Err(err)
        }
    }
}

async fn apply_inbound(
    conn: &mut sqlx::sqlite::SqliteConnection,
    incoming: NewInboundMessage,
) -> Result<InsertInboundResult> {
    let id = InboundMessageId::new();
    let created_at = Utc::now();
    let serialized_payload;
    let payload_json = if let Some(raw) = incoming.payload_json.as_deref() {
        raw
    } else {
        serialized_payload =
            serde_json::to_string(&incoming.payload).unwrap_or_else(|_| "{}".into());
        serialized_payload.as_str()
    };
    let media = incoming.content.media.as_ref();
    let media_json = media.and_then(|media| serde_json::to_string(media).ok());
    let result = sqlx::query(
        "INSERT INTO inbound_messages
         (id, organization_id, tenant_id, instance_id, provider_message_id, chat_id,
          from_me, push_name, text, message_timestamp, payload, created_at, kind, media, media_ref)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(instance_id, provider_message_id) DO NOTHING",
    )
    .bind(id.to_string())
    .bind(incoming.instance.organization_id.to_string())
    .bind(incoming.instance.tenant_id.to_string())
    .bind(incoming.instance.id.to_string())
    .bind(&incoming.provider_message_id)
    .bind(&incoming.chat_id)
    .bind(if incoming.from_me { 1 } else { 0 })
    .bind(&incoming.push_name)
    .bind(&incoming.text)
    .bind(incoming.message_timestamp)
    .bind(payload_json)
    .bind(created_at.to_rfc3339())
    .bind(&incoming.content.kind)
    .bind(media_json)
    .bind(&incoming.content.media_ref)
    .execute(&mut *conn)
    .await?;

    if result.rows_affected() == 0 {
        let row = sqlx::query(
            "SELECT * FROM inbound_messages
             WHERE instance_id = ? AND provider_message_id = ?",
        )
        .bind(incoming.instance.id.to_string())
        .bind(&incoming.provider_message_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(CoreError::NotFound)?;
        return Ok(InsertInboundResult {
            message: inbound_from_row(&row)?,
            inserted: false,
        });
    }

    if !incoming.from_me {
        sqlx::query(
            "UPDATE instance_rate_limits SET unreplied_outbound = 0, updated_at = ?
             WHERE instance_id = ? AND unreplied_outbound > 0",
        )
        .bind(created_at.to_rfc3339())
        .bind(incoming.instance.id.to_string())
        .execute(&mut *conn)
        .await?;
    }

    let message = InboundMessage {
        id,
        organization_id: incoming.instance.organization_id,
        tenant_id: incoming.instance.tenant_id,
        instance_id: incoming.instance.id,
        provider_message_id: incoming.provider_message_id,
        chat_id: incoming.chat_id,
        from_me: incoming.from_me,
        push_name: incoming.push_name,
        text: incoming.text,
        kind: incoming.content.kind,
        media: incoming.content.media,
        message_timestamp: incoming.message_timestamp,
        payload: incoming.payload,
        created_at,
    };
    queue_deliveries(conn, &message).await?;
    crate::automation::queue_message(conn, &message).await?;
    Ok(InsertInboundResult {
        message,
        inserted: true,
    })
}

/// Checks the limit, starts a new day and counts, all on the only writer, so
/// sends at the same moment can neither pass the limit nor reset each other's
/// count. A send that is already out is counted whatever the limit or a pause
/// says.
async fn apply_count_send(
    conn: &mut sqlx::sqlite::SqliteConnection,
    instance_id: InstanceId,
    already_sent: bool,
    now: DateTime<Utc>,
) -> Result<bool> {
    let cap = if already_sent {
        None
    } else {
        let row: Option<(Option<i64>, Option<DateTime<Utc>>)> = sqlx::query_as(
            "SELECT daily_cap, warmup_started_at FROM instance_rate_limits WHERE instance_id = ?",
        )
        .bind(instance_id.to_string())
        .fetch_optional(&mut *conn)
        .await?;
        let Some((daily_cap, warmup_started_at)) = row else {
            return Ok(false);
        };
        warmup_daily_cap(warmup_started_at, now, daily_cap)
    };
    // A send that waited past midnight counts towards the newer day.
    let result = sqlx::query(
        "UPDATE instance_rate_limits
         SET sent_count = CASE WHEN sent_on_date >= ?1 THEN sent_count + 1 ELSE 1 END,
             sent_on_date = MAX(COALESCE(sent_on_date, ''), ?1), updated_at = ?2
         WHERE instance_id = ?3 AND (?5 OR (paused = 0 AND circuit_open = 0))
           AND (?4 IS NULL OR CASE WHEN sent_on_date >= ?1 THEN sent_count ELSE 0 END < ?4)",
    )
    .bind(utc_date_key(now))
    .bind(now.to_rfc3339())
    .bind(instance_id.to_string())
    .bind(cap)
    .bind(already_sent)
    .execute(&mut *conn)
    .await?;
    Ok(result.rows_affected() == 1)
}

pub(crate) async fn apply_audit(
    conn: &mut sqlx::sqlite::SqliteConnection,
    entry: &AuditLog,
    details_json: &str,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO audit_logs
         (id, organization_id, tenant_id, actor_token_id, action, resource_type, resource_id,
          details, outcome, instance_id, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(entry.id.to_string())
    .bind(entry.organization_id.to_string())
    .bind(entry.tenant_id.map(|id| id.to_string()))
    .bind(entry.actor_token_id.to_string())
    .bind(&entry.action)
    .bind(&entry.resource_type)
    .bind(&entry.resource_id)
    .bind(details_json)
    .bind(&entry.outcome)
    .bind(entry.instance_id.map(|id| id.to_string()))
    .bind(entry.created_at.to_rfc3339())
    .execute(&mut *conn)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::AuthScope;
    use crate::store::Store;

    async fn seed_store() -> (
        Store,
        crate::models::WhatsAppInstance,
        crate::models::AuthContext,
    ) {
        let store = Store::connect_memory().await.unwrap();
        let org = store.insert_organization("Org").await.unwrap();
        let tenant = store.insert_tenant(org.id, "Tenant").await.unwrap();
        let instance = store
            .insert_instance(org.id, tenant.id, "Line", "line-a")
            .await
            .unwrap();
        let token = store
            .issue_token(AuthScope::Tenant {
                organization_id: org.id,
                tenant_id: tenant.id,
            })
            .await
            .unwrap();
        let actor = store.resolve_bearer(&token.raw_token).await.unwrap();
        (store, instance, actor)
    }

    fn inbound(instance: crate::models::WhatsAppInstance, id: &str) -> NewInboundMessage {
        NewInboundMessage {
            instance,
            provider_message_id: id.to_string(),
            chat_id: "chat".into(),
            from_me: false,
            push_name: Some("Bench".into()),
            text: Some(id.to_string()),
            content: Default::default(),
            message_timestamp: Some(1),
            payload: serde_json::json!({ "id": id }),
            payload_json: Some(format!("{{\"id\":\"{id}\"}}")),
        }
    }

    #[tokio::test]
    async fn concurrent_burst_is_durable_after_ack() {
        let (store, instance, _) = seed_store().await;
        let mut tasks = Vec::new();
        for i in 0..64 {
            let store = store.clone();
            let instance = instance.clone();
            tasks.push(tokio::spawn(async move {
                store
                    .insert_inbound_message(inbound(instance, &format!("burst-{i}")))
                    .await
                    .unwrap()
            }));
        }
        for task in tasks {
            let result = task.await.unwrap();
            assert!(result.inserted);
        }
        assert_eq!(store.count_inbound_messages().await.unwrap(), 64);
    }

    #[tokio::test]
    async fn concurrent_writes_share_commits() {
        let folder = std::env::temp_dir().join(format!("evo-batch-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&folder).unwrap();
        let url = format!("sqlite:{}/t.db?mode=rwc", folder.display());
        let store = Store::connect(&url).await.unwrap();
        let org = store.insert_organization("Org").await.unwrap();
        let tenant = store.insert_tenant(org.id, "Tenant").await.unwrap();
        let instance = store
            .insert_instance(org.id, tenant.id, "Line", "line-a")
            .await
            .unwrap();
        // Hold the only writer so that every write has to queue behind it.
        let held = store.pool().acquire().await.unwrap();
        let before = crate::coalesce::COMMITS.load(std::sync::atomic::Ordering::SeqCst);
        let mut tasks = tokio::task::JoinSet::new();
        for i in 0..100 {
            let store = store.clone();
            let message = inbound(instance.clone(), &format!("m-{i}"));
            tasks.spawn(async move { store.insert_inbound_message(message).await.unwrap() });
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        drop(held);
        while let Some(done) = tasks.join_next().await {
            assert!(done.unwrap().inserted);
        }
        let commits = crate::coalesce::COMMITS.load(std::sync::atomic::Ordering::SeqCst) - before;
        assert_eq!(store.count_inbound_messages().await.unwrap(), 100);
        // Other tests share the counter, so allow for a few of theirs.
        assert!(commits < 50, "100 writes took {commits} commits");
        let _ = std::fs::remove_dir_all(folder);
    }

    #[tokio::test]
    async fn bad_write_fails_only_its_own_caller() {
        let (store, instance, _) = seed_store().await;
        let held = store.pool().acquire().await.unwrap();
        let good = store.insert_inbound_message(inbound(instance.clone(), "good-1"));
        let bad = store.coalesce_inject_failure();
        let also = store.insert_inbound_message(inbound(instance, "good-2"));
        let release = async {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            drop(held);
        };
        let (good, bad, also, ()) = tokio::join!(good, bad, also, release);
        assert!(good.unwrap().inserted);
        assert!(bad.is_err());
        assert!(also.unwrap().inserted);
        assert_eq!(store.count_inbound_messages().await.unwrap(), 2);
    }

    #[tokio::test]
    async fn duplicate_webhook_is_deduped_without_second_row() {
        let (store, instance, _) = seed_store().await;
        let first = store
            .insert_inbound_message(inbound(instance.clone(), "dup-1"))
            .await
            .unwrap();
        assert!(first.inserted);
        let second = store
            .insert_inbound_message(inbound(instance, "dup-1"))
            .await
            .unwrap();
        assert!(!second.inserted);
        assert_eq!(first.message.id, second.message.id);
        assert_eq!(store.count_inbound_messages().await.unwrap(), 1);
    }

    #[tokio::test]
    async fn concurrent_audit_appends_are_durable() {
        let (store, instance, actor) = seed_store().await;
        let mut tasks = Vec::new();
        for i in 0..32 {
            let store = store.clone();
            let instance_id = instance.id;
            tasks.push(tokio::spawn(async move {
                store
                    .append_audit(
                        &actor,
                        "message.send_text",
                        "whatsapp_instance",
                        Some(instance_id.to_string()),
                        actor.scope.tenant_id(),
                        serde_json::json!({ "n": i, "instance_id": instance_id }),
                    )
                    .await
                    .unwrap()
            }));
        }
        for task in tasks {
            task.await.unwrap();
        }
        let logs = store.list_audit_logs(actor.scope).await.unwrap();
        assert_eq!(logs.len(), 32);
    }

    #[tokio::test]
    async fn coalescer_rolls_back_failed_batch_and_propagates_error() {
        let (store, instance, actor) = seed_store().await;
        store
            .insert_inbound_message(inbound(instance.clone(), "keep-me"))
            .await
            .unwrap();
        let err = store.coalesce_inject_failure().await.unwrap_err();
        assert!(err.to_string().contains("injected coalescer failure"));
        assert_eq!(store.count_inbound_messages().await.unwrap(), 1);
        store
            .append_audit(
                &actor,
                "message.send_text",
                "whatsapp_instance",
                Some(instance.id.to_string()),
                actor.scope.tenant_id(),
                serde_json::json!({ "ok": true }),
            )
            .await
            .unwrap();
        assert_eq!(store.list_audit_logs(actor.scope).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn cached_instance_still_enforces_tenant_isolation() {
        let store = Store::connect_memory().await.unwrap();
        let org = store.insert_organization("Org").await.unwrap();
        let tenant_a = store.insert_tenant(org.id, "A").await.unwrap();
        let tenant_b = store.insert_tenant(org.id, "B").await.unwrap();
        let instance_a = store
            .insert_instance(org.id, tenant_a.id, "A", "line-a")
            .await
            .unwrap();
        let scope_b = AuthScope::Tenant {
            organization_id: org.id,
            tenant_id: tenant_b.id,
        };
        let err = store
            .get_instance(scope_b, instance_a.id)
            .await
            .unwrap_err();
        assert!(matches!(err, crate::error::CoreError::Forbidden));
    }

    #[tokio::test]
    async fn a_send_that_waited_past_midnight_counts_towards_the_new_day() {
        let (store, instance, _) = seed_store().await;
        let defaults = crate::RateLimitDefaults {
            daily_cap: Some(2),
            ..Default::default()
        };
        let made = store.ensure_instance_rate_limit(&instance, &defaults).await;
        made.unwrap();
        let today = Utc::now();
        let yesterday = today - chrono::Duration::days(1);
        for (at, allowed) in [(today, true), (yesterday, true), (yesterday, false)] {
            let counted = store.try_consume_daily_send(instance.id, at).await;
            assert_eq!(counted.unwrap(), allowed);
        }
        let limit = store.get_instance_rate_limit(instance.id).await.unwrap();
        assert_eq!(limit.sent_count, 2);
        assert_eq!(limit.sent_on_date, Some(utc_date_key(today)));
    }
}
