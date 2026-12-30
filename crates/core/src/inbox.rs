use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{QueryBuilder, Row};
use tokio::sync::broadcast;

use crate::auth::generate_token;
use crate::engine::{Content, MediaInfo};
use crate::error::{CoreError, Result};
use crate::ids::{
    InboundMessageId, InstanceId, OrganizationId, TenantId, WebhookDeliveryId,
    WebhookSubscriptionId,
};
use crate::models::{AuthScope, WhatsAppInstance};
use crate::page::Page;
use crate::store::Store;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InboundMessage {
    pub id: InboundMessageId,
    pub organization_id: OrganizationId,
    pub tenant_id: TenantId,
    pub instance_id: InstanceId,
    pub provider_message_id: String,
    pub chat_id: String,
    pub from_me: bool,
    pub push_name: Option<String>,
    pub text: Option<String>,
    /// See [`Content::kind`]. Unknown for messages stored before it was kept.
    pub kind: Option<String>,
    pub media: Option<MediaInfo>,
    pub message_timestamp: Option<i64>,
    pub payload: serde_json::Value,
    pub created_at: DateTime<Utc>,
}

/// A queued delivery, ready to send.
#[derive(Debug, Clone)]
pub struct DueDelivery {
    pub id: WebhookDeliveryId,
    pub subscription_id: WebhookSubscriptionId,
    pub url: String,
    pub payload: String,
    pub attempts: i64,
}

#[derive(Debug, Clone)]
pub struct NewInboundMessage {
    pub instance: WhatsAppInstance,
    pub provider_message_id: String,
    pub chat_id: String,
    pub from_me: bool,
    pub push_name: Option<String>,
    pub text: Option<String>,
    pub content: Content,
    pub message_timestamp: Option<i64>,
    pub payload: serde_json::Value,
    /// Pre-serialized payload JSON. When present, insert skips a second encode.
    pub payload_json: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WebhookSubscription {
    pub id: WebhookSubscriptionId,
    pub organization_id: OrganizationId,
    pub tenant_id: TenantId,
    pub url: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WebhookDelivery {
    pub id: WebhookDeliveryId,
    pub subscription_id: WebhookSubscriptionId,
    pub inbound_message_id: Option<InboundMessageId>,
    pub organization_id: OrganizationId,
    pub tenant_id: TenantId,
    pub event_type: String,
    pub payload: serde_json::Value,
    pub status: String,
    pub attempts: i64,
    pub last_status_code: Option<i64>,
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct WebhookInstanceAuth {
    pub instance: WhatsAppInstance,
    pub secret: Option<String>,
    pub previous_secret: Option<String>,
    pub previous_secret_expires_at: Option<DateTime<Utc>>,
}

impl WebhookInstanceAuth {
    pub fn accepts_secret(&self, presented: &str, now: DateTime<Utc>) -> bool {
        if self
            .secret
            .as_deref()
            .is_some_and(|secret| secret == presented)
        {
            return true;
        }
        match (
            self.previous_secret.as_deref(),
            self.previous_secret_expires_at,
        ) {
            (Some(previous), Some(expires_at)) if now < expires_at => previous == presented,
            _ => false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct InsertInboundResult {
    pub message: InboundMessage,
    pub inserted: bool,
}

#[derive(Debug, Clone, Default)]
pub struct InboundFilter {
    pub tenant_id: Option<TenantId>,
    pub instance_id: Option<InstanceId>,
    pub chat_id: Option<String>,
    /// Text the message must contain, whatever the case of A to Z.
    pub search: Option<String>,
    pub page: Page,
}

const NEW_MESSAGES_MAX: i64 = 200;

/// Messages newer than a cursor, oldest first, and the cursor to ask with next.
/// A cursor lower than the one asked with means messages were removed: start again.
#[derive(Debug, Clone, Serialize)]
pub struct NewMessages {
    pub cursor: i64,
    pub messages: Vec<InboundMessage>,
}

impl Store {
    /// Unscoped instance listing used only to hydrate the local mock engine.
    pub async fn list_instances_unscoped(&self) -> Result<Vec<WhatsAppInstance>> {
        let rows = sqlx::query(
            "SELECT id, organization_id, tenant_id, name, engine_name, engine_kind, status, created_at
             FROM whatsapp_instances ORDER BY created_at",
        )
        .fetch_all(self.reader())
        .await?;
        rows.iter()
            .map(|row| {
                Ok(WhatsAppInstance {
                    id: parse_id(row.try_get::<String, _>("id")?)?,
                    organization_id: parse_id(row.try_get::<String, _>("organization_id")?)?,
                    tenant_id: parse_id(row.try_get::<String, _>("tenant_id")?)?,
                    name: row.try_get("name")?,
                    engine_name: row.try_get("engine_name")?,
                    engine_kind: row
                        .try_get::<String, _>("engine_kind")
                        .unwrap_or_else(|_| "mock".into()),
                    status: row.try_get("status")?,
                    created_at: parse_time(row.try_get::<String, _>("created_at")?)?,
                })
            })
            .collect()
    }

    /// Unscoped instance lookup used only by the inbound webhook authenticator.
    pub async fn webhook_instance_auth(
        &self,
        instance_id: InstanceId,
    ) -> Result<std::sync::Arc<WebhookInstanceAuth>> {
        if let Some(cached) = self.cached_webhook_auth(instance_id) {
            return Ok(cached);
        }
        let row = sqlx::query(
            "SELECT i.id, i.organization_id, i.tenant_id, i.name, i.engine_name, i.engine_kind, i.status,
                    i.created_at, s.secret, s.previous_secret, s.previous_secret_expires_at
             FROM whatsapp_instances i
             LEFT JOIN instance_webhook_secrets s ON s.instance_id = i.id
             WHERE i.id = ?",
        )
        .bind(instance_id.to_string())
        .fetch_optional(self.reader())
        .await?
        .ok_or(CoreError::NotFound)?;
        let instance = WhatsAppInstance {
            id: parse_id(row.try_get::<String, _>("id")?)?,
            organization_id: parse_id(row.try_get::<String, _>("organization_id")?)?,
            tenant_id: parse_id(row.try_get::<String, _>("tenant_id")?)?,
            name: row.try_get("name")?,
            engine_name: row.try_get("engine_name")?,
            engine_kind: row
                .try_get::<String, _>("engine_kind")
                .unwrap_or_else(|_| "mock".into()),
            status: row.try_get("status")?,
            created_at: parse_time(row.try_get::<String, _>("created_at")?)?,
        };
        let secret: Option<String> = row.try_get("secret")?;
        let previous_secret: Option<String> = row.try_get("previous_secret")?;
        let previous_expires_raw: Option<String> = row.try_get("previous_secret_expires_at")?;
        self.cache_instance(instance.clone());
        let auth = WebhookInstanceAuth {
            instance,
            secret,
            previous_secret,
            previous_secret_expires_at: previous_expires_raw.map(parse_time).transpose()?,
        };
        self.cache_webhook_auth(instance_id, auth);
        Ok(self
            .cached_webhook_auth(instance_id)
            .expect("webhook auth was just cached"))
    }

    pub async fn rotate_webhook_secret(
        &self,
        scope: AuthScope,
        instance_id: InstanceId,
    ) -> Result<(WhatsAppInstance, String)> {
        self.rotate_webhook_secret_with_grace(scope, instance_id, None)
            .await
    }

    pub async fn rotate_webhook_secret_with_grace(
        &self,
        scope: AuthScope,
        instance_id: InstanceId,
        grace_hours: Option<i64>,
    ) -> Result<(WhatsAppInstance, String)> {
        if !scope.can_administer() {
            return Err(CoreError::Forbidden);
        }
        let instance = self.get_instance(scope, instance_id).await?;
        let secret = format!("whsec_{}", generate_token().trim_start_matches("evr_"));
        let now = Utc::now();
        let existing: Option<String> =
            sqlx::query_scalar("SELECT secret FROM instance_webhook_secrets WHERE instance_id = ?")
                .bind(instance.id.to_string())
                .fetch_optional(self.reader())
                .await?;
        let grace = if existing.is_some() {
            grace_hours.unwrap_or(24)
        } else {
            grace_hours.unwrap_or(0)
        };
        if grace < 0 {
            return Err(CoreError::Invalid("grace_hours must be >= 0".into()));
        }
        let previous_expires = if existing.is_some() && grace > 0 {
            Some((now + chrono::Duration::hours(grace)).to_rfc3339())
        } else {
            None
        };
        sqlx::query(
            "INSERT INTO instance_webhook_secrets
             (instance_id, secret, created_at, rotated_at, previous_secret, previous_secret_expires_at)
             VALUES (?, ?, ?, ?, NULL, NULL)
             ON CONFLICT(instance_id) DO UPDATE SET
               previous_secret = instance_webhook_secrets.secret,
               previous_secret_expires_at = ?,
               secret = excluded.secret,
               rotated_at = excluded.rotated_at",
        )
        .bind(instance.id.to_string())
        .bind(&secret)
        .bind(now.to_rfc3339())
        .bind(now.to_rfc3339())
        .bind(previous_expires)
        .execute(self.pool())
        .await?;
        self.invalidate_instance(instance.id);
        Ok((instance, secret))
    }

    /// Test and operator helper that stores a known per-instance webhook secret.
    pub async fn set_webhook_secret(&self, instance_id: InstanceId, secret: &str) -> Result<()> {
        if secret.trim().is_empty() {
            return Err(CoreError::Invalid("webhook secret is required".into()));
        }
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO instance_webhook_secrets
             (instance_id, secret, created_at, rotated_at, previous_secret, previous_secret_expires_at)
             VALUES (?, ?, ?, NULL, NULL, NULL)
             ON CONFLICT(instance_id) DO UPDATE SET
               secret = excluded.secret,
               rotated_at = excluded.created_at,
               previous_secret = NULL,
               previous_secret_expires_at = NULL",
        )
        .bind(instance_id.to_string())
        .bind(secret)
        .bind(&now)
        .execute(self.pool())
        .await?;
        self.invalidate_instance(instance_id);
        Ok(())
    }

    pub async fn insert_inbound_message(
        &self,
        incoming: NewInboundMessage,
    ) -> Result<InsertInboundResult> {
        if let Some(existing) =
            self.cached_inbound_message(incoming.instance.id, &incoming.provider_message_id)
        {
            return Ok(InsertInboundResult {
                message: existing,
                inserted: false,
            });
        }
        self.enqueue_inbound(incoming).await
    }

    pub async fn count_inbound_messages(&self) -> Result<i64> {
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM inbound_messages")
            .fetch_one(self.reader())
            .await?;
        Ok(count)
    }

    pub async fn list_inbound_messages(
        &self,
        scope: AuthScope,
        filter: &InboundFilter,
    ) -> Result<Vec<InboundMessage>> {
        let (tenant_id, instance_id) = self
            .narrow(scope, filter.tenant_id, filter.instance_id)
            .await?;
        let mut query =
            QueryBuilder::new("SELECT * FROM inbound_messages WHERE organization_id = ");
        query.push_bind(scope.organization_id().to_string());
        if let Some(tenant_id) = tenant_id {
            query.push(" AND tenant_id = ");
            query.push_bind(tenant_id.to_string());
        }
        if let Some(instance_id) = instance_id {
            query.push(" AND instance_id = ");
            query.push_bind(instance_id.to_string());
        }
        if let Some(chat_id) = &filter.chat_id {
            query.push(" AND chat_id = ");
            query.push_bind(chat_id.clone());
        }
        if let Some(search) = &filter.search {
            let mut pattern = String::with_capacity(search.len() + 2);
            pattern.push('%');
            for letter in search.chars() {
                if matches!(letter, '%' | '_' | '\\') {
                    pattern.push('\\');
                }
                pattern.push(letter);
            }
            pattern.push('%');
            query.push(" AND text LIKE ");
            query.push_bind(pattern);
            query.push(" ESCAPE '\\'");
        }
        filter.page.push(&mut query, "inbound_messages");
        let rows = query.build().fetch_all(self.reader()).await?;
        rows.iter().map(inbound_from_row).collect()
    }

    /// Messages stored on a number after `after`, waiting up to `wait` for the
    /// first. Without `after` it only says where to start.
    pub async fn wait_for_messages(
        &self,
        scope: AuthScope,
        instance_id: InstanceId,
        after: Option<i64>,
        wait: std::time::Duration,
    ) -> Result<NewMessages> {
        self.get_instance(scope, instance_id).await?;
        // Listening starts before looking, so nothing falls in between.
        let mut changes = self.changes();
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let found = self.messages_after(instance_id, after).await?;
            let after = after.unwrap_or(found.cursor);
            if !found.messages.is_empty() || found.cursor < after {
                return Ok(found);
            }
            loop {
                match tokio::time::timeout_at(deadline, changes.recv()).await {
                    Ok(Ok(Some(changed))) if changed != instance_id => {}
                    // Too many changes to follow: look again.
                    Ok(Ok(Some(_)) | Err(broadcast::error::RecvError::Lagged(_))) => break,
                    Ok(Ok(None) | Err(broadcast::error::RecvError::Closed)) | Err(_) => {
                        return Ok(found);
                    }
                }
            }
        }
    }

    async fn messages_after(
        &self,
        instance_id: InstanceId,
        after: Option<i64>,
    ) -> Result<NewMessages> {
        let newest: i64 =
            sqlx::query_scalar("SELECT COALESCE(MAX(rowid), 0) FROM inbound_messages")
                .fetch_one(self.reader())
                .await?;
        let mut found = NewMessages {
            cursor: newest,
            messages: Vec::new(),
        };
        let Some(after) = after.filter(|after| *after < newest) else {
            return Ok(found);
        };
        // The `+` keeps SQLite on the new rows instead of the number's whole history.
        let rows = sqlx::query(
            "SELECT rowid AS position, * FROM inbound_messages
             WHERE rowid > ? AND rowid <= ? AND +instance_id = ? ORDER BY rowid LIMIT ?",
        )
        .bind(after)
        .bind(newest)
        .bind(instance_id.to_string())
        .bind(NEW_MESSAGES_MAX)
        .fetch_all(self.reader())
        .await?;
        if let Some(last) = rows
            .last()
            .filter(|_| rows.len() as i64 == NEW_MESSAGES_MAX)
        {
            found.cursor = last.try_get("position")?;
        }
        found.messages = rows.iter().map(inbound_from_row).collect::<Result<_>>()?;
        Ok(found)
    }

    /// A message, its number, and what the engine needs to fetch its file.
    pub async fn inbound_media(
        &self,
        scope: AuthScope,
        id: InboundMessageId,
    ) -> Result<(InboundMessage, WhatsAppInstance, Option<String>)> {
        let row = sqlx::query("SELECT * FROM inbound_messages WHERE id = ?")
            .bind(id.to_string())
            .fetch_optional(self.reader())
            .await?
            .ok_or(CoreError::NotFound)?;
        let message = inbound_from_row(&row)?;
        let instance = self.get_instance(scope, message.instance_id).await?;
        Ok((message, instance, row.try_get("media_ref")?))
    }

    /// The tenant and instance to filter by: what was asked for, limited to
    /// what the caller may see.
    async fn narrow(
        &self,
        scope: AuthScope,
        tenant_id: Option<TenantId>,
        instance_id: Option<InstanceId>,
    ) -> Result<(Option<TenantId>, Option<InstanceId>)> {
        if let Some(tenant_id) = tenant_id {
            self.get_tenant(scope, tenant_id).await?;
        }
        if let Some(instance_id) = instance_id {
            self.get_instance(scope, instance_id).await?;
        }
        let tenant = scope.tenant_id();
        if tenant.is_some() && tenant_id.is_some() && tenant != tenant_id {
            return Err(CoreError::Forbidden);
        }
        Ok((tenant.or(tenant_id), scope.instance_id().or(instance_id)))
    }

    pub async fn create_webhook_subscription(
        &self,
        scope: AuthScope,
        tenant_id: TenantId,
        url: &str,
    ) -> Result<WebhookSubscription> {
        if !scope.can_administer() {
            return Err(CoreError::Forbidden);
        }
        let tenant = self.get_tenant(scope, tenant_id).await?;
        let url = url.trim();
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            return Err(CoreError::Invalid(
                "webhook url must start with http:// or https://".into(),
            ));
        }
        let subscription = WebhookSubscription {
            id: WebhookSubscriptionId::new(),
            organization_id: tenant.organization_id,
            tenant_id: tenant.id,
            url: url.to_string(),
            created_at: Utc::now(),
        };
        match sqlx::query(
            "INSERT INTO webhook_subscriptions (id, organization_id, tenant_id, url, created_at)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(subscription.id.to_string())
        .bind(subscription.organization_id.to_string())
        .bind(subscription.tenant_id.to_string())
        .bind(&subscription.url)
        .bind(subscription.created_at.to_rfc3339())
        .execute(self.pool())
        .await
        {
            Ok(_) => {
                self.invalidate_subscriptions(subscription.tenant_id);
                Ok(subscription)
            }
            Err(err) if is_unique_violation(&err) => Err(CoreError::Conflict(
                "webhook url is already registered for this tenant".into(),
            )),
            Err(err) => Err(err.into()),
        }
    }

    pub async fn list_webhook_subscriptions(
        &self,
        scope: AuthScope,
        tenant_id: Option<TenantId>,
    ) -> Result<Vec<WebhookSubscription>> {
        if let Some(tenant_id) = tenant_id {
            self.get_tenant(scope, tenant_id).await?;
        }
        let rows = match (scope, tenant_id) {
            (
                AuthScope::Tenant {
                    organization_id,
                    tenant_id,
                }
                | AuthScope::Instance {
                    organization_id,
                    tenant_id,
                    ..
                },
                requested,
            ) => {
                if requested.is_some_and(|id| id != tenant_id) {
                    return Err(CoreError::Forbidden);
                }
                sqlx::query(
                    "SELECT id, organization_id, tenant_id, url, created_at
                     FROM webhook_subscriptions
                     WHERE organization_id = ? AND tenant_id = ?
                     ORDER BY created_at",
                )
                .bind(organization_id.to_string())
                .bind(tenant_id.to_string())
                .fetch_all(self.reader())
                .await?
            }
            (AuthScope::Overseer { organization_id }, Some(tenant_id)) => {
                sqlx::query(
                    "SELECT id, organization_id, tenant_id, url, created_at
                     FROM webhook_subscriptions
                     WHERE organization_id = ? AND tenant_id = ?
                     ORDER BY created_at",
                )
                .bind(organization_id.to_string())
                .bind(tenant_id.to_string())
                .fetch_all(self.reader())
                .await?
            }
            (AuthScope::Overseer { organization_id }, None) => {
                sqlx::query(
                    "SELECT id, organization_id, tenant_id, url, created_at
                     FROM webhook_subscriptions
                     WHERE organization_id = ?
                     ORDER BY created_at",
                )
                .bind(organization_id.to_string())
                .fetch_all(self.reader())
                .await?
            }
        };
        rows.iter().map(subscription_from_row).collect()
    }

    pub async fn list_subscriptions_for_tenant(
        &self,
        tenant_id: TenantId,
    ) -> Result<Vec<WebhookSubscription>> {
        if let Some(cached) = self.cached_subscriptions(tenant_id) {
            return Ok(cached);
        }
        let rows = sqlx::query(
            "SELECT id, organization_id, tenant_id, url, created_at
             FROM webhook_subscriptions WHERE tenant_id = ? ORDER BY created_at",
        )
        .bind(tenant_id.to_string())
        .fetch_all(self.reader())
        .await?;
        let subscriptions: Vec<WebhookSubscription> = rows
            .iter()
            .map(subscription_from_row)
            .collect::<Result<_>>()?;
        self.cache_subscriptions(tenant_id, subscriptions.clone());
        Ok(subscriptions)
    }

    /// Pending deliveries whose time has come, oldest first, at most
    /// `per_subscriber` each so that a backlog cannot crowd out the others.
    pub async fn list_due_deliveries(
        &self,
        per_subscriber: i64,
        now: DateTime<Utc>,
    ) -> Result<Vec<DueDelivery>> {
        let rows = sqlx::query(
            "SELECT due.id, due.subscription_id, due.payload, due.attempts, s.url
             FROM (
                SELECT id, subscription_id, payload, attempts, created_at,
                       ROW_NUMBER() OVER (
                           PARTITION BY subscription_id ORDER BY created_at, id
                       ) AS place
                FROM webhook_deliveries
                WHERE status = 'pending' AND next_attempt_at <= ?
             ) AS due
             JOIN webhook_subscriptions s ON s.id = due.subscription_id
             WHERE due.place <= ?
             ORDER BY due.created_at, due.id",
        )
        .bind(now.to_rfc3339())
        .bind(per_subscriber)
        .fetch_all(self.reader())
        .await?;
        rows.iter()
            .map(|row| {
                Ok(DueDelivery {
                    id: parse_id(row.try_get("id")?)?,
                    subscription_id: parse_id(row.try_get("subscription_id")?)?,
                    url: row.try_get("url")?,
                    payload: row.try_get("payload")?,
                    attempts: row.try_get("attempts")?,
                })
            })
            .collect()
    }

    /// Record one attempt. Only a pending delivery moves: delivered and failed are final.
    pub async fn record_delivery_attempt(
        &self,
        delivery_id: WebhookDeliveryId,
        status: &str,
        attempts: i64,
        last_status_code: Option<i64>,
        last_error: Option<String>,
        next_attempt_at: Option<DateTime<Utc>>,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE webhook_deliveries
             SET status = ?, attempts = ?, last_status_code = ?, last_error = ?,
                 next_attempt_at = ?, updated_at = ?
             WHERE id = ? AND status = 'pending'",
        )
        .bind(status)
        .bind(attempts)
        .bind(last_status_code)
        .bind(last_error)
        .bind(next_attempt_at.map(|at| at.to_rfc3339()))
        .bind(Utc::now().to_rfc3339())
        .bind(delivery_id.to_string())
        .execute(self.pool())
        .await?;
        Ok(())
    }

    pub async fn list_webhook_deliveries(
        &self,
        scope: AuthScope,
        tenant_id: Option<TenantId>,
        page: &Page,
    ) -> Result<Vec<WebhookDelivery>> {
        let (tenant_id, instance_id) = self.narrow(scope, tenant_id, None).await?;
        let mut query =
            QueryBuilder::new("SELECT * FROM webhook_deliveries WHERE organization_id = ");
        query.push_bind(scope.organization_id().to_string());
        if let Some(tenant_id) = tenant_id {
            query.push(" AND tenant_id = ");
            query.push_bind(tenant_id.to_string());
        }
        // The payload carries message text, so a token for one line sees only that line's.
        if let Some(instance_id) = instance_id {
            query.push(
                " AND inbound_message_id IN (SELECT id FROM inbound_messages WHERE instance_id = ",
            );
            query.push_bind(instance_id.to_string());
            query.push(")");
        }
        page.push(&mut query, "webhook_deliveries");
        let rows = query.build().fetch_all(self.reader()).await?;
        rows.iter().map(delivery_from_row).collect()
    }
}

fn parse_id<T: std::str::FromStr>(raw: String) -> Result<T> {
    T::from_str(&raw).map_err(|_| CoreError::Invalid("invalid id in database".into()))
}

fn parse_time(raw: String) -> Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(&raw)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|_| CoreError::Invalid("invalid timestamp in database".into()))
}

pub(crate) fn inbound_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<InboundMessage> {
    let payload_raw: String = row.try_get("payload")?;
    let media_raw: Option<String> = row.try_get("media")?;
    let from_me: i64 = row.try_get("from_me")?;
    Ok(InboundMessage {
        id: parse_id(row.try_get::<String, _>("id")?)?,
        organization_id: parse_id(row.try_get::<String, _>("organization_id")?)?,
        tenant_id: parse_id(row.try_get::<String, _>("tenant_id")?)?,
        instance_id: parse_id(row.try_get::<String, _>("instance_id")?)?,
        provider_message_id: row.try_get("provider_message_id")?,
        chat_id: row.try_get("chat_id")?,
        from_me: from_me != 0,
        push_name: row.try_get("push_name")?,
        text: row.try_get("text")?,
        kind: row.try_get("kind")?,
        media: media_raw.and_then(|raw| serde_json::from_str(&raw).ok()),
        message_timestamp: row.try_get("message_timestamp")?,
        payload: serde_json::from_str(&payload_raw).unwrap_or_else(|_| serde_json::json!({})),
        created_at: parse_time(row.try_get::<String, _>("created_at")?)?,
    })
}

fn subscription_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<WebhookSubscription> {
    Ok(WebhookSubscription {
        id: parse_id(row.try_get::<String, _>("id")?)?,
        organization_id: parse_id(row.try_get::<String, _>("organization_id")?)?,
        tenant_id: parse_id(row.try_get::<String, _>("tenant_id")?)?,
        url: row.try_get("url")?,
        created_at: parse_time(row.try_get::<String, _>("created_at")?)?,
    })
}

fn delivery_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<WebhookDelivery> {
    let inbound_raw: Option<String> = row.try_get("inbound_message_id")?;
    let payload_raw: String = row.try_get("payload")?;
    Ok(WebhookDelivery {
        id: parse_id(row.try_get::<String, _>("id")?)?,
        subscription_id: parse_id(row.try_get::<String, _>("subscription_id")?)?,
        inbound_message_id: inbound_raw.map(parse_id).transpose()?,
        organization_id: parse_id(row.try_get::<String, _>("organization_id")?)?,
        tenant_id: parse_id(row.try_get::<String, _>("tenant_id")?)?,
        event_type: row.try_get("event_type")?,
        payload: serde_json::from_str(&payload_raw).unwrap_or_else(|_| serde_json::json!({})),
        status: row.try_get("status")?,
        attempts: row.try_get("attempts")?,
        last_status_code: row.try_get("last_status_code")?,
        last_error: row.try_get("last_error")?,
        created_at: parse_time(row.try_get::<String, _>("created_at")?)?,
        updated_at: parse_time(row.try_get::<String, _>("updated_at")?)?,
    })
}

fn is_unique_violation(err: &sqlx::Error) -> bool {
    match err {
        sqlx::Error::Database(db) => db.message().contains("UNIQUE"),
        _ => false,
    }
}

/// Queue one delivery per subscriber of the message's tenant. Runs inside the
/// transaction that stores the message, so neither exists without the other.
pub(crate) async fn queue_deliveries(
    conn: &mut sqlx::sqlite::SqliteConnection,
    message: &InboundMessage,
) -> Result<()> {
    let tenant = message.tenant_id.to_string();
    let subscriptions: Vec<String> =
        sqlx::query_scalar("SELECT id FROM webhook_subscriptions WHERE tenant_id = ?")
            .bind(&tenant)
            .fetch_all(&mut *conn)
            .await?;
    if subscriptions.is_empty() {
        return Ok(());
    }
    let event = (
        "messages.upsert",
        message_event(message, "messages.upsert").to_string(),
    );
    for subscription in subscriptions {
        let id = WebhookDeliveryId::new();
        insert_delivery(conn, id, &subscription, message, &event, message.created_at).await?;
    }
    Ok(())
}

pub(crate) fn message_event(message: &InboundMessage, event: &str) -> serde_json::Value {
    serde_json::json!({
        "id": message.id.to_string(),
        "event": event,
        "organization_id": message.organization_id.to_string(),
        "tenant_id": message.tenant_id.to_string(),
        "instance_id": message.instance_id.to_string(),
        "provider_message_id": message.provider_message_id,
        "chat_id": message.chat_id,
        "from_me": message.from_me,
        "push_name": message.push_name,
        "text": message.text,
        "kind": message.kind,
        "media": message.media,
        "timestamp": message.message_timestamp,
    })
}

/// `event` is its type and its payload.
pub(crate) async fn insert_delivery(
    conn: &mut sqlx::sqlite::SqliteConnection,
    id: WebhookDeliveryId,
    subscription: &str,
    message: &InboundMessage,
    event: &(&str, String),
    now: DateTime<Utc>,
) -> Result<()> {
    let now = now.to_rfc3339();
    sqlx::query(
        "INSERT INTO webhook_deliveries
         (id, subscription_id, inbound_message_id, organization_id, tenant_id, event_type,
          payload, status, attempts, next_attempt_at, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, 'pending', 0, ?, ?, ?)",
    )
    .bind(id.to_string())
    .bind(subscription)
    .bind(message.id.to_string())
    .bind(message.organization_id.to_string())
    .bind(message.tenant_id.to_string())
    .bind(event.0)
    .bind(&event.1)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&mut *conn)
    .await?;
    Ok(())
}
