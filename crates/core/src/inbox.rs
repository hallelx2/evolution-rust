use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::auth::generate_token;
use crate::error::{CoreError, Result};
use crate::ids::{
    InboundMessageId, InstanceId, OrganizationId, TenantId, WebhookDeliveryId,
    WebhookSubscriptionId,
};
use crate::models::{AuthScope, WhatsAppInstance};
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
    pub message_timestamp: Option<i64>,
    pub payload: serde_json::Value,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct NewInboundMessage {
    pub instance: WhatsAppInstance,
    pub provider_message_id: String,
    pub chat_id: String,
    pub from_me: bool,
    pub push_name: Option<String>,
    pub text: Option<String>,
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

impl Store {
    /// Unscoped instance listing used only to hydrate the local mock engine.
    pub async fn list_instances_unscoped(&self) -> Result<Vec<WhatsAppInstance>> {
        let rows = sqlx::query(
            "SELECT id, organization_id, tenant_id, name, engine_name, engine_kind, status, created_at
             FROM whatsapp_instances ORDER BY created_at",
        )
        .fetch_all(self.pool())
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
    ) -> Result<WebhookInstanceAuth> {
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
        .fetch_optional(self.pool())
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
        let auth = WebhookInstanceAuth {
            instance,
            secret,
            previous_secret,
            previous_secret_expires_at: previous_expires_raw.map(parse_time).transpose()?,
        };
        self.cache_webhook_auth(instance_id, auth.clone());
        Ok(auth)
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
                .fetch_optional(self.pool())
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
        self.invalidate_webhook_auth(instance.id);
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
        self.invalidate_webhook_auth(instance_id);
        Ok(())
    }

    pub async fn insert_inbound_message(
        &self,
        incoming: NewInboundMessage,
    ) -> Result<InsertInboundResult> {
        let id = InboundMessageId::new();
        let created_at = Utc::now();
        let result = sqlx::query(
            "INSERT INTO inbound_messages
             (id, organization_id, tenant_id, instance_id, provider_message_id, chat_id,
              from_me, push_name, text, message_timestamp, payload, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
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
        .bind(incoming.payload_json.clone().unwrap_or_else(|| {
            serde_json::to_string(&incoming.payload).unwrap_or_else(|_| "{}".into())
        }))
        .bind(created_at.to_rfc3339())
        .execute(self.pool())
        .await?;

        if result.rows_affected() == 0 {
            let existing = self
                .get_inbound_by_provider(incoming.instance.id, &incoming.provider_message_id)
                .await?;
            return Ok(InsertInboundResult {
                message: existing,
                inserted: false,
            });
        }

        Ok(InsertInboundResult {
            message: InboundMessage {
                id,
                organization_id: incoming.instance.organization_id,
                tenant_id: incoming.instance.tenant_id,
                instance_id: incoming.instance.id,
                provider_message_id: incoming.provider_message_id,
                chat_id: incoming.chat_id,
                from_me: incoming.from_me,
                push_name: incoming.push_name,
                text: incoming.text,
                message_timestamp: incoming.message_timestamp,
                payload: incoming.payload,
                created_at,
            },
            inserted: true,
        })
    }

    pub async fn count_inbound_messages(&self) -> Result<i64> {
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM inbound_messages")
            .fetch_one(self.pool())
            .await?;
        Ok(count)
    }

    pub async fn list_inbound_messages(
        &self,
        scope: AuthScope,
        tenant_id: Option<TenantId>,
        instance_id: Option<InstanceId>,
    ) -> Result<Vec<InboundMessage>> {
        if let Some(tenant_id) = tenant_id {
            self.get_tenant(scope, tenant_id).await?;
        }
        if let Some(instance_id) = instance_id {
            self.get_instance(scope, instance_id).await?;
        }

        let rows = match (scope, tenant_id, instance_id) {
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
                requested_tenant,
                instance_id,
            ) => {
                if requested_tenant.is_some_and(|id| id != tenant_id) {
                    return Err(CoreError::Forbidden);
                }
                if let Some(instance_id) = instance_id {
                    sqlx::query(
                        "SELECT * FROM inbound_messages
                         WHERE organization_id = ? AND tenant_id = ? AND instance_id = ?
                         ORDER BY created_at DESC",
                    )
                    .bind(organization_id.to_string())
                    .bind(tenant_id.to_string())
                    .bind(instance_id.to_string())
                    .fetch_all(self.pool())
                    .await?
                } else {
                    sqlx::query(
                        "SELECT * FROM inbound_messages
                         WHERE organization_id = ? AND tenant_id = ?
                         ORDER BY created_at DESC",
                    )
                    .bind(organization_id.to_string())
                    .bind(tenant_id.to_string())
                    .fetch_all(self.pool())
                    .await?
                }
            }
            (AuthScope::Overseer { organization_id }, tenant_id, instance_id) => {
                match (tenant_id, instance_id) {
                    (Some(tenant_id), Some(instance_id)) => {
                        sqlx::query(
                            "SELECT * FROM inbound_messages
                             WHERE organization_id = ? AND tenant_id = ? AND instance_id = ?
                             ORDER BY created_at DESC",
                        )
                        .bind(organization_id.to_string())
                        .bind(tenant_id.to_string())
                        .bind(instance_id.to_string())
                        .fetch_all(self.pool())
                        .await?
                    }
                    (Some(tenant_id), None) => {
                        sqlx::query(
                            "SELECT * FROM inbound_messages
                             WHERE organization_id = ? AND tenant_id = ?
                             ORDER BY created_at DESC",
                        )
                        .bind(organization_id.to_string())
                        .bind(tenant_id.to_string())
                        .fetch_all(self.pool())
                        .await?
                    }
                    (None, Some(instance_id)) => {
                        sqlx::query(
                            "SELECT * FROM inbound_messages
                             WHERE organization_id = ? AND instance_id = ?
                             ORDER BY created_at DESC",
                        )
                        .bind(organization_id.to_string())
                        .bind(instance_id.to_string())
                        .fetch_all(self.pool())
                        .await?
                    }
                    (None, None) => {
                        sqlx::query(
                            "SELECT * FROM inbound_messages
                             WHERE organization_id = ?
                             ORDER BY created_at DESC",
                        )
                        .bind(organization_id.to_string())
                        .fetch_all(self.pool())
                        .await?
                    }
                }
            }
        };
        let mut messages: Vec<InboundMessage> =
            rows.iter().map(inbound_from_row).collect::<Result<_>>()?;
        if let Some(scoped_instance) = scope.instance_id() {
            messages.retain(|message| message.instance_id == scoped_instance);
        }
        Ok(messages)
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
            Ok(_) => Ok(subscription),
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
                .fetch_all(self.pool())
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
                .fetch_all(self.pool())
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
                .fetch_all(self.pool())
                .await?
            }
        };
        rows.iter().map(subscription_from_row).collect()
    }

    pub async fn list_subscriptions_for_tenant(
        &self,
        tenant_id: TenantId,
    ) -> Result<Vec<WebhookSubscription>> {
        let rows = sqlx::query(
            "SELECT id, organization_id, tenant_id, url, created_at
             FROM webhook_subscriptions WHERE tenant_id = ? ORDER BY created_at",
        )
        .bind(tenant_id.to_string())
        .fetch_all(self.pool())
        .await?;
        rows.iter().map(subscription_from_row).collect()
    }

    pub async fn insert_webhook_delivery(
        &self,
        subscription: &WebhookSubscription,
        inbound_message_id: Option<InboundMessageId>,
        event_type: &str,
        payload: &serde_json::Value,
    ) -> Result<WebhookDelivery> {
        let now = Utc::now();
        let delivery = WebhookDelivery {
            id: WebhookDeliveryId::new(),
            subscription_id: subscription.id,
            inbound_message_id,
            organization_id: subscription.organization_id,
            tenant_id: subscription.tenant_id,
            event_type: event_type.to_string(),
            payload: payload.clone(),
            status: "pending".into(),
            attempts: 0,
            last_status_code: None,
            last_error: None,
            created_at: now,
            updated_at: now,
        };
        sqlx::query(
            "INSERT INTO webhook_deliveries
             (id, subscription_id, inbound_message_id, organization_id, tenant_id, event_type,
              payload, status, attempts, last_status_code, last_error, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(delivery.id.to_string())
        .bind(delivery.subscription_id.to_string())
        .bind(delivery.inbound_message_id.map(|id| id.to_string()))
        .bind(delivery.organization_id.to_string())
        .bind(delivery.tenant_id.to_string())
        .bind(&delivery.event_type)
        .bind(serde_json::to_string(&delivery.payload).unwrap_or_else(|_| "{}".into()))
        .bind(&delivery.status)
        .bind(delivery.attempts)
        .bind(delivery.last_status_code)
        .bind(&delivery.last_error)
        .bind(delivery.created_at.to_rfc3339())
        .bind(delivery.updated_at.to_rfc3339())
        .execute(self.pool())
        .await?;
        Ok(delivery)
    }

    pub async fn record_webhook_delivery_attempt(
        &self,
        delivery_id: WebhookDeliveryId,
        status: &str,
        attempts: i64,
        last_status_code: Option<i64>,
        last_error: Option<String>,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE webhook_deliveries
             SET status = ?, attempts = ?, last_status_code = ?, last_error = ?, updated_at = ?
             WHERE id = ?",
        )
        .bind(status)
        .bind(attempts)
        .bind(last_status_code)
        .bind(last_error)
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
    ) -> Result<Vec<WebhookDelivery>> {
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
                    "SELECT * FROM webhook_deliveries
                     WHERE organization_id = ? AND tenant_id = ?
                     ORDER BY created_at DESC",
                )
                .bind(organization_id.to_string())
                .bind(tenant_id.to_string())
                .fetch_all(self.pool())
                .await?
            }
            (AuthScope::Overseer { organization_id }, Some(tenant_id)) => {
                sqlx::query(
                    "SELECT * FROM webhook_deliveries
                     WHERE organization_id = ? AND tenant_id = ?
                     ORDER BY created_at DESC",
                )
                .bind(organization_id.to_string())
                .bind(tenant_id.to_string())
                .fetch_all(self.pool())
                .await?
            }
            (AuthScope::Overseer { organization_id }, None) => {
                sqlx::query(
                    "SELECT * FROM webhook_deliveries
                     WHERE organization_id = ?
                     ORDER BY created_at DESC",
                )
                .bind(organization_id.to_string())
                .fetch_all(self.pool())
                .await?
            }
        };
        rows.iter().map(delivery_from_row).collect()
    }

    async fn get_inbound_by_provider(
        &self,
        instance_id: InstanceId,
        provider_message_id: &str,
    ) -> Result<InboundMessage> {
        let row = sqlx::query(
            "SELECT * FROM inbound_messages
             WHERE instance_id = ? AND provider_message_id = ?",
        )
        .bind(instance_id.to_string())
        .bind(provider_message_id)
        .fetch_optional(self.pool())
        .await?
        .ok_or(CoreError::NotFound)?;
        inbound_from_row(&row)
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

fn inbound_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<InboundMessage> {
    let payload_raw: String = row.try_get("payload")?;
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
