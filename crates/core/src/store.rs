use chrono::{DateTime, Utc};
use parking_lot::RwLock;
use rustc_hash::FxHashMap;
use serde_json::json;
use sqlx::{Row, SqlitePool};
use std::collections::{HashMap, VecDeque};
use std::str::FromStr;
use std::sync::Arc;
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::auth::{generate_token, hash_token, hash_token_bytes};
use crate::coalesce::{spawn_writer, WriteOp, WRITE_QUEUE_CAPACITY};
use crate::db::{migrate_if_needed, open_reader, open_writer, spawn_checkpointer};
use crate::engine::EngineKind;
use crate::error::{CoreError, Result};
use crate::ids::{
    AuditLogId, ContactNoteId, InstanceId, OrganizationId, StagedSendId, TenantId, TokenId,
};
use crate::inbox::{
    InboundMessage, InsertInboundResult, NewInboundMessage, WebhookInstanceAuth,
    WebhookSubscription,
};
use crate::models::{
    AuditLog, AuditLogFilter, AuthContext, AuthScope, ContactNote, IssuedToken, Organization,
    ScopeKind, ScopedToken, StagedSend, StagedSendStatus, Tenant, TokenMetadata, WhatsAppInstance,
};

const AUTH_CACHE_CAPACITY: usize = 4096;
const INBOUND_DEDUP_CAPACITY: usize = 4096;
/// A listener that falls further behind reads the database instead.
const CHANGE_CAPACITY: usize = 256;

type InboundDedupKey = (InstanceId, String);

#[derive(Clone)]
pub struct Store {
    writer: SqlitePool,
    reader: SqlitePool,
    auth_cache: Arc<RwLock<FxHashMap<[u8; 32], AuthContext>>>,
    webhook_cache: Arc<RwLock<FxHashMap<InstanceId, Arc<WebhookInstanceAuth>>>>,
    instance_cache: Arc<RwLock<FxHashMap<InstanceId, WhatsAppInstance>>>,
    subscription_cache: Arc<RwLock<FxHashMap<TenantId, Vec<WebhookSubscription>>>>,
    inbound_dedup: Arc<RwLock<InboundDedup>>,
    write_tx: mpsc::Sender<WriteOp>,
    changes: broadcast::Sender<Option<InstanceId>>,
}

#[derive(Default)]
pub(crate) struct InboundDedup {
    order: VecDeque<InboundDedupKey>,
    messages: FxHashMap<InboundDedupKey, InboundMessage>,
}

pub(crate) fn remember_inbound(dedup: &RwLock<InboundDedup>, message: &InboundMessage) {
    let key = (message.instance_id, message.provider_message_id.clone());
    let mut dedup = dedup.write();
    if dedup.messages.contains_key(&key) {
        return;
    }
    if dedup.order.len() >= INBOUND_DEDUP_CAPACITY {
        if let Some(old) = dedup.order.pop_front() {
            dedup.messages.remove(&old);
        }
    }
    let mut slim = message.clone();
    slim.payload = json!({});
    dedup.order.push_back(key.clone());
    dedup.messages.insert(key, slim);
}

impl Store {
    pub async fn connect(database_url: &str) -> Result<Self> {
        let writer = open_writer(database_url).await?;
        migrate_if_needed(&writer).await?;
        let reader = open_reader(database_url, &writer).await?;
        spawn_checkpointer(database_url, &writer).await?;
        let (write_tx, write_rx) = mpsc::channel(WRITE_QUEUE_CAPACITY);
        let store = Self {
            writer,
            reader,
            auth_cache: Arc::new(RwLock::new(FxHashMap::default())),
            webhook_cache: Arc::new(RwLock::new(FxHashMap::default())),
            instance_cache: Arc::new(RwLock::new(FxHashMap::default())),
            subscription_cache: Arc::new(RwLock::new(FxHashMap::default())),
            inbound_dedup: Arc::new(RwLock::new(InboundDedup::default())),
            write_tx,
            changes: broadcast::channel(CHANGE_CAPACITY).0,
        };
        spawn_writer(
            store.writer.clone(),
            store.inbound_dedup.clone(),
            store.changes.clone(),
            write_rx,
        );
        Ok(store)
    }

    pub async fn connect_memory() -> Result<Self> {
        Self::connect("sqlite::memory:").await
    }

    pub async fn migrate(&self) -> Result<()> {
        migrate_if_needed(&self.writer).await
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.writer
    }

    pub fn reader(&self) -> &SqlitePool {
        &self.reader
    }

    /// The number each newly stored message belongs to. `None` means the server
    /// is stopping, so nobody should wait any longer.
    pub(crate) fn changes(&self) -> broadcast::Receiver<Option<InstanceId>> {
        self.changes.subscribe()
    }

    /// Answers everyone waiting for a message, so that they do not hold up a stop.
    pub fn stop_waiting(&self) {
        let _ = self.changes.send(None);
    }

    pub(crate) fn cached_inbound_message(
        &self,
        instance_id: InstanceId,
        provider_message_id: &str,
    ) -> Option<InboundMessage> {
        self.inbound_dedup
            .read()
            .messages
            .get(&(instance_id, provider_message_id.to_string()))
            .cloned()
    }

    pub(crate) async fn enqueue_inbound(
        &self,
        incoming: NewInboundMessage,
    ) -> Result<InsertInboundResult> {
        self.enqueue_write(|reply| WriteOp::Inbound {
            incoming: Box::new(incoming),
            reply,
        })
        .await
    }

    /// Counts a send that no limit applies to, without waiting for the disk.
    /// Writes keep their order, so the audit entry that follows lands with it
    /// or after it.
    pub async fn count_unlimited_send(&self, instance_id: InstanceId, now: DateTime<Utc>) {
        let (reply, _) = oneshot::channel();
        let op = WriteOp::CountSend {
            instance_id,
            already_sent: true,
            now,
            reply,
        };
        if self.write_tx.send(op).await.is_err() {
            tracing::error!(%instance_id, "a send was not counted: the writer stopped");
        }
    }

    pub(crate) async fn enqueue_count_send(
        &self,
        instance_id: InstanceId,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        self.enqueue_write(|reply| WriteOp::CountSend {
            instance_id,
            already_sent: false,
            now,
            reply,
        })
        .await
    }

    pub(crate) fn cache_instance(&self, instance: WhatsAppInstance) {
        let mut cache = self.instance_cache.write();
        if cache.len() >= AUTH_CACHE_CAPACITY && !cache.contains_key(&instance.id) {
            cache.clear();
        }
        cache.insert(instance.id, instance);
    }

    pub(crate) fn invalidate_instance(&self, instance_id: InstanceId) {
        self.instance_cache.write().remove(&instance_id);
        self.invalidate_webhook_auth(instance_id);
    }

    fn cached_instance(&self, instance_id: InstanceId) -> Option<WhatsAppInstance> {
        self.instance_cache.read().get(&instance_id).cloned()
    }

    pub(crate) fn invalidate_subscriptions(&self, tenant_id: TenantId) {
        self.subscription_cache.write().remove(&tenant_id);
    }

    pub(crate) fn cached_subscriptions(
        &self,
        tenant_id: TenantId,
    ) -> Option<Vec<WebhookSubscription>> {
        self.subscription_cache.read().get(&tenant_id).cloned()
    }

    pub(crate) fn cache_subscriptions(
        &self,
        tenant_id: TenantId,
        subscriptions: Vec<WebhookSubscription>,
    ) {
        self.subscription_cache
            .write()
            .insert(tenant_id, subscriptions);
    }

    async fn enqueue_write<T>(
        &self,
        op: impl FnOnce(oneshot::Sender<Result<T>>) -> WriteOp,
    ) -> Result<T> {
        let (tx, rx) = oneshot::channel();
        self.write_tx
            .send(op(tx))
            .await
            .map_err(|_| CoreError::Invalid("write coalescer stopped".into()))?;
        rx.await
            .map_err(|_| CoreError::Invalid("write coalescer dropped reply".into()))?
    }

    #[cfg(test)]
    pub async fn coalesce_inject_failure(&self) -> Result<()> {
        self.enqueue_write(|reply| WriteOp::FailBatch { reply })
            .await
    }

    pub async fn organization_count(&self) -> Result<i64> {
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM organizations")
            .fetch_one(self.reader())
            .await?;
        Ok(count)
    }

    /// Unscoped insert used only by bootstrap / test seeding.
    pub async fn insert_organization(&self, name: &str) -> Result<Organization> {
        let org = Organization {
            id: OrganizationId::new(),
            name: name.to_string(),
            created_at: Utc::now(),
        };
        sqlx::query("INSERT INTO organizations (id, name, created_at) VALUES (?, ?, ?)")
            .bind(org.id.to_string())
            .bind(&org.name)
            .bind(org.created_at.to_rfc3339())
            .execute(&self.writer)
            .await?;
        Ok(org)
    }

    pub async fn insert_tenant(
        &self,
        organization_id: OrganizationId,
        name: &str,
    ) -> Result<Tenant> {
        let tenant = Tenant {
            id: TenantId::new(),
            organization_id,
            name: name.to_string(),
            created_at: Utc::now(),
        };
        sqlx::query(
            "INSERT INTO tenants (id, organization_id, name, created_at) VALUES (?, ?, ?, ?)",
        )
        .bind(tenant.id.to_string())
        .bind(tenant.organization_id.to_string())
        .bind(&tenant.name)
        .bind(tenant.created_at.to_rfc3339())
        .execute(&self.writer)
        .await?;
        Ok(tenant)
    }

    pub async fn insert_instance(
        &self,
        organization_id: OrganizationId,
        tenant_id: TenantId,
        name: &str,
        engine_name: &str,
    ) -> Result<WhatsAppInstance> {
        self.insert_instance_with_kind(
            organization_id,
            tenant_id,
            name,
            engine_name,
            EngineKind::Mock,
        )
        .await
    }

    pub async fn insert_instance_with_kind(
        &self,
        organization_id: OrganizationId,
        tenant_id: TenantId,
        name: &str,
        engine_name: &str,
        engine_kind: EngineKind,
    ) -> Result<WhatsAppInstance> {
        let instance = WhatsAppInstance {
            id: InstanceId::new(),
            organization_id,
            tenant_id,
            name: name.to_string(),
            engine_name: engine_name.to_string(),
            engine_kind: engine_kind.as_str().to_string(),
            status: "unknown".to_string(),
            created_at: Utc::now(),
        };
        sqlx::query(
            "INSERT INTO whatsapp_instances
             (id, organization_id, tenant_id, name, engine_name, engine_kind, status, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(instance.id.to_string())
        .bind(instance.organization_id.to_string())
        .bind(instance.tenant_id.to_string())
        .bind(&instance.name)
        .bind(&instance.engine_name)
        .bind(&instance.engine_kind)
        .bind(&instance.status)
        .bind(instance.created_at.to_rfc3339())
        .execute(&self.writer)
        .await?;
        self.cache_instance(instance.clone());
        Ok(instance)
    }

    /// Every number runs on the server's one engine, so its record follows the
    /// engine this server was started with. Call it before serving requests.
    pub async fn record_engine_kind(&self, kind: EngineKind) -> Result<()> {
        sqlx::query("UPDATE whatsapp_instances SET engine_kind = ? WHERE engine_kind <> ?")
            .bind(kind.as_str())
            .bind(kind.as_str())
            .execute(&self.writer)
            .await?;
        Ok(())
    }

    pub async fn issue_token(&self, scope: AuthScope) -> Result<IssuedToken> {
        self.issue_token_named(scope, "token", None).await
    }

    pub async fn issue_token_named(
        &self,
        scope: AuthScope,
        name: &str,
        expires_at: Option<DateTime<Utc>>,
    ) -> Result<IssuedToken> {
        self.assert_scope_exists(scope).await?;
        let raw_token = generate_token();
        let token_prefix = token_prefix(&raw_token);
        let record = ScopedToken {
            id: TokenId::new(),
            token_hash: hash_token(&raw_token),
            scope,
            name: if name.trim().is_empty() {
                "token".into()
            } else {
                name.trim().to_string()
            },
            token_prefix: token_prefix.clone(),
            created_at: Utc::now(),
            expires_at,
            last_used_at: None,
            revoked_at: None,
        };
        let (kind, tenant_id, instance_id) = match scope {
            AuthScope::Overseer { .. } => (ScopeKind::Overseer, None, None),
            AuthScope::Tenant { tenant_id, .. } => (ScopeKind::Tenant, Some(tenant_id), None),
            AuthScope::Instance {
                tenant_id,
                instance_id,
                ..
            } => (ScopeKind::Instance, Some(tenant_id), Some(instance_id)),
        };
        sqlx::query(
            "INSERT INTO scoped_tokens
             (id, token_hash, scope_kind, organization_id, tenant_id, instance_id,
              name, token_prefix, created_at, expires_at, last_used_at, revoked_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, NULL)",
        )
        .bind(record.id.to_string())
        .bind(&record.token_hash)
        .bind(match kind {
            ScopeKind::Overseer => "overseer",
            ScopeKind::Tenant => "tenant",
            ScopeKind::Instance => "instance",
        })
        .bind(scope.organization_id().to_string())
        .bind(tenant_id.map(|id| id.to_string()))
        .bind(instance_id.map(|id| id.to_string()))
        .bind(&record.name)
        .bind(&record.token_prefix)
        .bind(record.created_at.to_rfc3339())
        .bind(expires_at.map(|ts| ts.to_rfc3339()))
        .execute(&self.writer)
        .await?;
        Ok(IssuedToken { record, raw_token })
    }

    pub async fn resolve_bearer(&self, raw_token: &str) -> Result<AuthContext> {
        if raw_token.is_empty() {
            return Err(CoreError::Unauthorized);
        }
        let token_hash_bytes = hash_token_bytes(raw_token);
        if let Some(cached) = self.cached_auth(&token_hash_bytes) {
            return Ok(cached);
        }
        let token_hash = hex::encode(token_hash_bytes);
        let row = sqlx::query(
            "SELECT id, scope_kind, organization_id, tenant_id, instance_id, revoked_at, expires_at
             FROM scoped_tokens WHERE token_hash = ?",
        )
        .bind(&token_hash)
        .fetch_optional(self.reader())
        .await?;
        let Some(row) = row else {
            return Err(CoreError::Unauthorized);
        };
        let revoked_at: Option<String> = row.try_get("revoked_at")?;
        if revoked_at.is_some() {
            self.invalidate_auth_hash(&token_hash_bytes);
            return Err(CoreError::Unauthorized);
        }
        let expires_at: Option<String> = row.try_get("expires_at")?;
        if let Some(expires_at) = expires_at {
            if parse_time(expires_at)? <= Utc::now() {
                self.invalidate_auth_hash(&token_hash_bytes);
                return Err(CoreError::Unauthorized);
            }
        }
        let token_id = parse_id::<TokenId>(row.try_get::<String, _>("id")?)?;
        let organization_id =
            parse_id::<OrganizationId>(row.try_get::<String, _>("organization_id")?)?;
        let scope_kind: String = row.try_get("scope_kind")?;
        let scope = match scope_kind.as_str() {
            "overseer" => AuthScope::Overseer { organization_id },
            "tenant" => {
                let tenant_raw: Option<String> = row.try_get("tenant_id")?;
                let tenant_id =
                    parse_id::<TenantId>(tenant_raw.ok_or_else(|| {
                        CoreError::Invalid("tenant token missing tenant_id".into())
                    })?)?;
                AuthScope::Tenant {
                    organization_id,
                    tenant_id,
                }
            }
            "instance" => {
                let tenant_raw: Option<String> = row.try_get("tenant_id")?;
                let instance_raw: Option<String> = row.try_get("instance_id")?;
                let tenant_id = parse_id::<TenantId>(tenant_raw.ok_or_else(|| {
                    CoreError::Invalid("instance token missing tenant_id".into())
                })?)?;
                let instance_id = parse_id::<InstanceId>(instance_raw.ok_or_else(|| {
                    CoreError::Invalid("instance token missing instance_id".into())
                })?)?;
                AuthScope::Instance {
                    organization_id,
                    tenant_id,
                    instance_id,
                }
            }
            other => {
                return Err(CoreError::Invalid(format!("unknown scope_kind {other}")));
            }
        };
        let context = AuthContext { token_id, scope };
        self.cache_auth(token_hash_bytes, context);
        // Opportunistic last_used_at write: only on cache miss so the hot path
        // stays a hash lookup after the first successful resolve.
        let _ = sqlx::query("UPDATE scoped_tokens SET last_used_at = ? WHERE id = ?")
            .bind(Utc::now().to_rfc3339())
            .bind(token_id.to_string())
            .execute(&self.writer)
            .await;
        Ok(context)
    }

    /// Revoke a scoped token and drop any cached authorization immediately.
    pub async fn revoke_token(&self, token_id: TokenId) -> Result<()> {
        let row = sqlx::query("SELECT token_hash FROM scoped_tokens WHERE id = ?")
            .bind(token_id.to_string())
            .fetch_optional(self.reader())
            .await?
            .ok_or(CoreError::NotFound)?;
        let token_hash: String = row.try_get("token_hash")?;
        sqlx::query("UPDATE scoped_tokens SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL")
            .bind(Utc::now().to_rfc3339())
            .bind(token_id.to_string())
            .execute(&self.writer)
            .await?;
        if let Ok(bytes) = decode_token_hash(&token_hash) {
            self.invalidate_auth_hash(&bytes);
        }
        Ok(())
    }

    fn cached_auth(&self, token_hash: &[u8; 32]) -> Option<AuthContext> {
        self.auth_cache.read().get(token_hash).copied()
    }

    fn cache_auth(&self, token_hash: [u8; 32], context: AuthContext) {
        let mut cache = self.auth_cache.write();
        if cache.len() >= AUTH_CACHE_CAPACITY && !cache.contains_key(&token_hash) {
            cache.clear();
        }
        cache.insert(token_hash, context);
    }

    fn invalidate_auth_hash(&self, token_hash: &[u8; 32]) {
        self.auth_cache.write().remove(token_hash);
    }

    pub(crate) fn cached_webhook_auth(
        &self,
        instance_id: InstanceId,
    ) -> Option<Arc<WebhookInstanceAuth>> {
        self.webhook_cache.read().get(&instance_id).cloned()
    }

    pub(crate) fn cache_webhook_auth(&self, instance_id: InstanceId, auth: WebhookInstanceAuth) {
        let mut cache = self.webhook_cache.write();
        if cache.len() >= AUTH_CACHE_CAPACITY && !cache.contains_key(&instance_id) {
            cache.clear();
        }
        cache.insert(instance_id, Arc::new(auth));
    }

    pub(crate) fn invalidate_webhook_auth(&self, instance_id: InstanceId) {
        self.webhook_cache.write().remove(&instance_id);
    }

    pub async fn get_instances_by_ids(
        &self,
        ids: &[InstanceId],
    ) -> Result<HashMap<InstanceId, WhatsAppInstance>> {
        let mut found = HashMap::new();
        if ids.is_empty() {
            return Ok(found);
        }
        let mut builder = sqlx::QueryBuilder::new(
            "SELECT id, organization_id, tenant_id, name, engine_name, engine_kind, status, created_at
             FROM whatsapp_instances WHERE id IN (",
        );
        {
            let mut separated = builder.separated(", ");
            for id in ids {
                separated.push_bind(id.to_string());
            }
        }
        builder.push(")");
        let rows = builder.build().fetch_all(self.reader()).await?;
        for row in rows {
            let instance = instance_from_row(&row)?;
            found.insert(instance.id, instance);
        }
        Ok(found)
    }

    pub async fn get_organization(&self, scope: AuthScope) -> Result<Organization> {
        let row = sqlx::query("SELECT id, name, created_at FROM organizations WHERE id = ?")
            .bind(scope.organization_id().to_string())
            .fetch_optional(self.reader())
            .await?
            .ok_or(CoreError::NotFound)?;
        organization_from_row(&row)
    }

    pub async fn list_tenants(&self, scope: AuthScope) -> Result<Vec<Tenant>> {
        let rows = match scope {
            AuthScope::Overseer { organization_id } => {
                sqlx::query(
                    "SELECT id, organization_id, name, created_at
                     FROM tenants WHERE organization_id = ? ORDER BY created_at",
                )
                .bind(organization_id.to_string())
                .fetch_all(self.reader())
                .await?
            }
            AuthScope::Tenant {
                organization_id,
                tenant_id,
            }
            | AuthScope::Instance {
                organization_id,
                tenant_id,
                ..
            } => {
                sqlx::query(
                    "SELECT id, organization_id, name, created_at
                     FROM tenants WHERE organization_id = ? AND id = ?",
                )
                .bind(organization_id.to_string())
                .bind(tenant_id.to_string())
                .fetch_all(self.reader())
                .await?
            }
        };
        rows.iter().map(tenant_from_row).collect()
    }

    pub async fn get_tenant(&self, scope: AuthScope, tenant_id: TenantId) -> Result<Tenant> {
        if !scope.allows_tenant(scope.organization_id(), tenant_id) && !scope.is_overseer() {
            return Err(CoreError::Forbidden);
        }
        let row = sqlx::query(
            "SELECT id, organization_id, name, created_at
             FROM tenants WHERE id = ? AND organization_id = ?",
        )
        .bind(tenant_id.to_string())
        .bind(scope.organization_id().to_string())
        .fetch_optional(self.reader())
        .await?
        .ok_or(CoreError::NotFound)?;
        let tenant = tenant_from_row(&row)?;
        if !scope.allows_tenant(tenant.organization_id, tenant.id) {
            return Err(CoreError::Forbidden);
        }
        Ok(tenant)
    }

    pub async fn create_tenant(&self, scope: AuthScope, name: &str) -> Result<Tenant> {
        if !scope.is_overseer() {
            return Err(CoreError::Forbidden);
        }
        if name.trim().is_empty() {
            return Err(CoreError::Invalid("tenant name is required".into()));
        }
        self.insert_tenant(scope.organization_id(), name.trim())
            .await
    }

    pub async fn list_instances(
        &self,
        scope: AuthScope,
        tenant_id: Option<TenantId>,
    ) -> Result<Vec<WhatsAppInstance>> {
        if let Some(tenant_id) = tenant_id {
            self.get_tenant(scope, tenant_id).await?;
        }
        let rows =
            match (scope, tenant_id) {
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
                    "SELECT id, organization_id, tenant_id, name, engine_name, engine_kind, status, created_at
                     FROM whatsapp_instances
                     WHERE organization_id = ? AND tenant_id = ?
                     ORDER BY created_at",
                )
                .bind(organization_id.to_string())
                .bind(tenant_id.to_string())
                .fetch_all(self.reader())
                .await?
                }
                (AuthScope::Overseer { organization_id }, Some(tenant_id)) => sqlx::query(
                    "SELECT id, organization_id, tenant_id, name, engine_name, engine_kind, status, created_at
                     FROM whatsapp_instances
                     WHERE organization_id = ? AND tenant_id = ?
                     ORDER BY created_at",
                )
                .bind(organization_id.to_string())
                .bind(tenant_id.to_string())
                .fetch_all(self.reader())
                .await?,
                (AuthScope::Overseer { organization_id }, None) => sqlx::query(
                    "SELECT id, organization_id, tenant_id, name, engine_name, engine_kind, status, created_at
                     FROM whatsapp_instances
                     WHERE organization_id = ?
                     ORDER BY created_at",
                )
                .bind(organization_id.to_string())
                .fetch_all(self.reader())
                .await?,
            };
        let mut instances: Vec<WhatsAppInstance> =
            rows.iter().map(instance_from_row).collect::<Result<_>>()?;
        if let Some(instance_id) = scope.instance_id() {
            instances.retain(|instance| instance.id == instance_id);
        }
        Ok(instances)
    }

    /// Resolve an instance by typed ID, then enforce the caller's scope.
    pub async fn get_instance(
        &self,
        scope: AuthScope,
        instance_id: InstanceId,
    ) -> Result<WhatsAppInstance> {
        let instance = if let Some(cached) = self.cached_instance(instance_id) {
            cached
        } else {
            let row = sqlx::query(
                "SELECT id, organization_id, tenant_id, name, engine_name, engine_kind, status, created_at
                 FROM whatsapp_instances WHERE id = ?",
            )
            .bind(instance_id.to_string())
            .fetch_optional(self.reader())
            .await?
            .ok_or(CoreError::NotFound)?;
            let instance = instance_from_row(&row)?;
            self.cache_instance(instance.clone());
            instance
        };
        if !scope.allows_organization(instance.organization_id) {
            return Err(CoreError::Forbidden);
        }
        if !scope.allows_instance(instance.organization_id, instance.tenant_id, instance.id) {
            return Err(CoreError::Forbidden);
        }
        Ok(instance)
    }

    /// The instance behind an engine session. Should an old database hold the
    /// name twice, the first owner keeps it.
    pub async fn instance_by_engine_name(&self, engine_name: &str) -> Result<WhatsAppInstance> {
        let row = sqlx::query(
            "SELECT id, organization_id, tenant_id, name, engine_name, engine_kind, status, created_at
             FROM whatsapp_instances WHERE engine_name = ?
             ORDER BY created_at LIMIT 1",
        )
        .bind(engine_name)
        .fetch_optional(self.reader())
        .await?
        .ok_or(CoreError::NotFound)?;
        instance_from_row(&row)
    }

    /// Names held by more than one organisation, from before that was refused.
    pub async fn shared_engine_names(&self) -> Result<Vec<String>> {
        let names = sqlx::query_scalar(
            "SELECT engine_name FROM whatsapp_instances
             GROUP BY engine_name COLLATE NOCASE
             HAVING COUNT(DISTINCT organization_id) > 1",
        )
        .fetch_all(self.reader())
        .await?;
        Ok(names)
    }

    pub async fn create_instance(
        &self,
        scope: AuthScope,
        tenant_id: TenantId,
        name: &str,
        engine_name: &str,
        engine_kind: EngineKind,
    ) -> Result<WhatsAppInstance> {
        if !scope.can_administer() {
            return Err(CoreError::Forbidden);
        }
        let tenant = self.get_tenant(scope, tenant_id).await?;
        if name.trim().is_empty() {
            return Err(CoreError::Invalid("name is required".into()));
        }
        if engine_name.trim().is_empty() {
            return Err(CoreError::Invalid("engine_name is required".into()));
        }
        validate_engine_name(engine_name.trim())?;
        match self
            .insert_instance_with_kind(
                tenant.organization_id,
                tenant.id,
                name.trim(),
                engine_name.trim(),
                engine_kind,
            )
            .await
        {
            Ok(instance) => Ok(instance),
            Err(CoreError::Database(err))
                if is_unique_violation(&err) || is_engine_name_taken(&err) =>
            {
                Err(CoreError::Conflict("engine_name is already in use".into()))
            }
            Err(err) => Err(err),
        }
    }

    pub async fn append_audit(
        &self,
        actor: &AuthContext,
        action: &str,
        resource_type: &str,
        resource_id: Option<String>,
        tenant_id: Option<TenantId>,
        details: serde_json::Value,
    ) -> Result<AuditLog> {
        self.append_audit_with_outcome(
            actor,
            action,
            resource_type,
            resource_id,
            tenant_id,
            details,
            "allowed",
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn append_audit_with_outcome(
        &self,
        actor: &AuthContext,
        action: &str,
        resource_type: &str,
        resource_id: Option<String>,
        tenant_id: Option<TenantId>,
        details: serde_json::Value,
        outcome: &str,
    ) -> Result<AuditLog> {
        let outcome = match outcome {
            "allowed" | "blocked" | "failed" => outcome,
            other => {
                return Err(CoreError::Invalid(format!(
                    "audit outcome must be allowed, blocked, or failed, got {other}"
                )));
            }
        };
        let instance_id = details
            .get("instance_id")
            .and_then(|value| value.as_str())
            .and_then(|raw| raw.parse().ok())
            .or_else(|| {
                if resource_type == "whatsapp_instance" {
                    resource_id.as_deref().and_then(|raw| raw.parse().ok())
                } else {
                    actor.scope.instance_id()
                }
            });
        let entry = AuditLog {
            id: AuditLogId::new(),
            organization_id: actor.scope.organization_id(),
            tenant_id: tenant_id.or(actor.scope.tenant_id()),
            actor_token_id: actor.token_id,
            action: action.to_string(),
            resource_type: resource_type.to_string(),
            resource_id,
            details,
            outcome: outcome.to_string(),
            instance_id,
            created_at: Utc::now(),
        };
        let details_json = serde_json::to_string(&entry.details).unwrap_or_else(|_| "{}".into());
        self.enqueue_write(|reply| WriteOp::Audit {
            entry: Box::new(entry.clone()),
            details_json,
            reply,
        })
        .await
    }

    pub async fn list_audit_logs(&self, scope: AuthScope) -> Result<Vec<AuditLog>> {
        self.list_audit_logs_filtered(scope, &AuditLogFilter::default())
            .await
    }

    pub async fn list_audit_logs_filtered(
        &self,
        scope: AuthScope,
        filter: &AuditLogFilter,
    ) -> Result<Vec<AuditLog>> {
        if let Some(tenant_id) = filter.tenant_id {
            self.get_tenant(scope, tenant_id).await?;
        }
        if let Some(instance_id) = filter.instance_id {
            self.get_instance(scope, instance_id).await?;
        }
        let tenant_id = match (scope.tenant_id(), filter.tenant_id) {
            (Some(scoped), Some(requested)) if scoped != requested => {
                return Err(CoreError::Forbidden);
            }
            (Some(scoped), _) => Some(scoped),
            (None, requested) => requested,
        };
        let instance_id = match (scope.instance_id(), filter.instance_id) {
            (Some(scoped), Some(requested)) if scoped != requested => {
                return Err(CoreError::Forbidden);
            }
            (Some(scoped), _) => Some(scoped),
            (None, requested) => requested,
        };
        let mut builder = sqlx::QueryBuilder::new(
            "SELECT id, organization_id, tenant_id, actor_token_id, action,
                    resource_type, resource_id, details, outcome, instance_id, created_at
             FROM audit_logs WHERE organization_id = ",
        );
        builder.push_bind(scope.organization_id().to_string());
        if let Some(tenant_id) = tenant_id {
            builder.push(" AND tenant_id = ");
            builder.push_bind(tenant_id.to_string());
        }
        if let Some(outcome) = filter.outcome.as_deref() {
            builder.push(" AND outcome = ");
            builder.push_bind(outcome.to_string());
        }
        if let Some(action) = filter.action.as_deref() {
            builder.push(" AND action LIKE ");
            builder.push_bind(format!("%{action}%"));
        }
        if let Some(instance_id) = instance_id {
            builder.push(" AND instance_id = ");
            builder.push_bind(instance_id.to_string());
        }
        filter.page.push(&mut builder, "audit_logs");
        let rows = builder.build().fetch_all(self.reader()).await?;
        rows.iter().map(audit_from_row).collect()
    }

    pub async fn issue_token_for_caller(
        &self,
        actor: AuthScope,
        requested: AuthScope,
    ) -> Result<IssuedToken> {
        self.issue_token_for_caller_named(actor, requested, "token", None)
            .await
    }

    pub async fn issue_token_for_caller_named(
        &self,
        actor: AuthScope,
        requested: AuthScope,
        name: &str,
        expires_at: Option<DateTime<Utc>>,
    ) -> Result<IssuedToken> {
        if actor.is_instance_agent() {
            return Err(CoreError::Forbidden);
        }
        if requested.organization_id() != actor.organization_id() {
            return Err(CoreError::Forbidden);
        }
        match (actor, requested) {
            (AuthScope::Overseer { .. }, _) => {}
            (
                AuthScope::Tenant {
                    tenant_id: actor_tenant,
                    ..
                },
                AuthScope::Tenant { tenant_id, .. } | AuthScope::Instance { tenant_id, .. },
            ) if actor_tenant == tenant_id => {}
            _ => return Err(CoreError::Forbidden),
        }
        if let Some(tenant_id) = requested.tenant_id() {
            self.get_tenant(actor, tenant_id).await?;
        }
        if let AuthScope::Instance { instance_id, .. } = requested {
            self.get_instance(actor, instance_id).await?;
        }
        self.issue_token_named(requested, name, expires_at).await
    }

    pub async fn list_tokens(&self, scope: AuthScope) -> Result<Vec<TokenMetadata>> {
        if scope.is_instance_agent() {
            return Err(CoreError::Forbidden);
        }
        let rows = match scope {
            AuthScope::Overseer { organization_id } => {
                sqlx::query(
                    "SELECT id, scope_kind, organization_id, tenant_id, instance_id, name,
                            token_prefix, created_at, expires_at, last_used_at, revoked_at
                     FROM scoped_tokens WHERE organization_id = ?
                     ORDER BY created_at",
                )
                .bind(organization_id.to_string())
                .fetch_all(self.reader())
                .await?
            }
            AuthScope::Tenant {
                organization_id,
                tenant_id,
            } => {
                sqlx::query(
                    "SELECT id, scope_kind, organization_id, tenant_id, instance_id, name,
                            token_prefix, created_at, expires_at, last_used_at, revoked_at
                     FROM scoped_tokens
                     WHERE organization_id = ? AND tenant_id = ?
                     ORDER BY created_at",
                )
                .bind(organization_id.to_string())
                .bind(tenant_id.to_string())
                .fetch_all(self.reader())
                .await?
            }
            AuthScope::Instance { .. } => return Err(CoreError::Forbidden),
        };
        rows.iter().map(token_metadata_from_row).collect()
    }

    pub async fn revoke_token_for_caller(
        &self,
        scope: AuthScope,
        token_id: TokenId,
    ) -> Result<TokenMetadata> {
        if scope.is_instance_agent() {
            return Err(CoreError::Forbidden);
        }
        let row = sqlx::query(
            "SELECT id, scope_kind, organization_id, tenant_id, instance_id, name,
                    token_prefix, created_at, expires_at, last_used_at, revoked_at, token_hash
             FROM scoped_tokens WHERE id = ?",
        )
        .bind(token_id.to_string())
        .fetch_optional(self.reader())
        .await?
        .ok_or(CoreError::NotFound)?;
        let metadata = token_metadata_from_row(&row)?;
        if metadata.scope.organization_id() != scope.organization_id() {
            return Err(CoreError::Forbidden);
        }
        if let Some(tenant_id) = scope.tenant_id() {
            if metadata.scope.tenant_id() != Some(tenant_id) {
                return Err(CoreError::Forbidden);
            }
        }
        self.revoke_token(token_id).await?;
        let mut revoked = metadata;
        revoked.revoked_at = Some(Utc::now());
        Ok(revoked)
    }

    pub async fn auto_send_policy(
        &self,
        scope: AuthScope,
        instance_id: InstanceId,
    ) -> Result<bool> {
        let instance = self.get_instance(scope, instance_id).await?;
        let row = sqlx::query(
            "SELECT auto_send_policy FROM instance_auto_send_policies WHERE instance_id = ?",
        )
        .bind(instance.id.to_string())
        .fetch_optional(self.reader())
        .await?;
        match row {
            Some(row) => {
                let flag: i64 = row.try_get("auto_send_policy")?;
                Ok(flag != 0)
            }
            None => Ok(false),
        }
    }

    pub async fn set_auto_send_policy(
        &self,
        scope: AuthScope,
        instance_id: InstanceId,
        enabled: bool,
    ) -> Result<bool> {
        let instance = self.get_instance(scope, instance_id).await?;
        sqlx::query(
            "INSERT INTO instance_auto_send_policies
             (instance_id, organization_id, tenant_id, auto_send_policy, updated_at)
             VALUES (?, ?, ?, ?, ?)
             ON CONFLICT(instance_id) DO UPDATE SET
               auto_send_policy = excluded.auto_send_policy,
               updated_at = excluded.updated_at",
        )
        .bind(instance.id.to_string())
        .bind(instance.organization_id.to_string())
        .bind(instance.tenant_id.to_string())
        .bind(if enabled { 1 } else { 0 })
        .bind(Utc::now().to_rfc3339())
        .execute(&self.writer)
        .await?;
        Ok(enabled)
    }

    pub async fn upsert_contact_notes(
        &self,
        scope: AuthScope,
        instance_id: InstanceId,
        contact_jid: &str,
        notes: &str,
    ) -> Result<ContactNote> {
        let instance = self.get_instance(scope, instance_id).await?;
        let contact_jid = contact_jid.trim();
        if contact_jid.is_empty() {
            return Err(CoreError::Invalid("contact_jid is required".into()));
        }
        let existing = sqlx::query(
            "SELECT id, organization_id, tenant_id, instance_id, contact_jid, notes, updated_at
             FROM contact_notes
             WHERE tenant_id = ? AND instance_id = ? AND contact_jid = ?",
        )
        .bind(instance.tenant_id.to_string())
        .bind(instance.id.to_string())
        .bind(contact_jid)
        .fetch_optional(self.reader())
        .await?;
        let now = Utc::now();
        if let Some(row) = existing {
            let id = parse_id::<ContactNoteId>(row.try_get::<String, _>("id")?)?;
            sqlx::query("UPDATE contact_notes SET notes = ?, updated_at = ? WHERE id = ?")
                .bind(notes)
                .bind(now.to_rfc3339())
                .bind(id.to_string())
                .execute(&self.writer)
                .await?;
            return Ok(ContactNote {
                id,
                organization_id: instance.organization_id,
                tenant_id: instance.tenant_id,
                instance_id: instance.id,
                contact_jid: contact_jid.to_string(),
                notes: notes.to_string(),
                updated_at: now,
            });
        }
        let note = ContactNote {
            id: ContactNoteId::new(),
            organization_id: instance.organization_id,
            tenant_id: instance.tenant_id,
            instance_id: instance.id,
            contact_jid: contact_jid.to_string(),
            notes: notes.to_string(),
            updated_at: now,
        };
        sqlx::query(
            "INSERT INTO contact_notes
             (id, organization_id, tenant_id, instance_id, contact_jid, notes, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(note.id.to_string())
        .bind(note.organization_id.to_string())
        .bind(note.tenant_id.to_string())
        .bind(note.instance_id.to_string())
        .bind(&note.contact_jid)
        .bind(&note.notes)
        .bind(note.updated_at.to_rfc3339())
        .execute(&self.writer)
        .await?;
        Ok(note)
    }

    pub async fn get_contact_notes(
        &self,
        scope: AuthScope,
        instance_id: InstanceId,
        contact_jid: &str,
    ) -> Result<Option<ContactNote>> {
        let instance = self.get_instance(scope, instance_id).await?;
        let row = sqlx::query(
            "SELECT id, organization_id, tenant_id, instance_id, contact_jid, notes, updated_at
             FROM contact_notes
             WHERE tenant_id = ? AND instance_id = ? AND contact_jid = ?",
        )
        .bind(instance.tenant_id.to_string())
        .bind(instance.id.to_string())
        .bind(contact_jid)
        .fetch_optional(self.reader())
        .await?;
        row.as_ref().map(contact_note_from_row).transpose()
    }

    pub async fn insert_staged_send(
        &self,
        actor: &AuthContext,
        instance_id: InstanceId,
        to_jid: &str,
        body: &str,
        status: StagedSendStatus,
    ) -> Result<StagedSend> {
        let instance = self.get_instance(actor.scope, instance_id).await?;
        let now = Utc::now();
        let staged = StagedSend {
            id: StagedSendId::new(),
            organization_id: instance.organization_id,
            tenant_id: instance.tenant_id,
            instance_id: instance.id,
            to_jid: to_jid.to_string(),
            body: body.to_string(),
            status,
            created_by_token_id: actor.token_id,
            created_at: now,
            updated_at: now,
            edit_note: None,
            error: None,
        };
        sqlx::query(
            "INSERT INTO staged_sends
             (id, organization_id, tenant_id, instance_id, to_jid, body, status,
              created_by_token_id, created_at, updated_at, edit_note)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
        )
        .bind(staged.id.to_string())
        .bind(staged.organization_id.to_string())
        .bind(staged.tenant_id.to_string())
        .bind(staged.instance_id.to_string())
        .bind(&staged.to_jid)
        .bind(&staged.body)
        .bind(staged.status.as_str())
        .bind(staged.created_by_token_id.to_string())
        .bind(staged.created_at.to_rfc3339())
        .bind(staged.updated_at.to_rfc3339())
        .execute(&self.writer)
        .await?;
        Ok(staged)
    }

    pub async fn get_staged_send(
        &self,
        scope: AuthScope,
        staged_id: StagedSendId,
    ) -> Result<StagedSend> {
        let row = sqlx::query(
            "SELECT id, organization_id, tenant_id, instance_id, to_jid, body, status,
                    created_by_token_id, created_at, updated_at, edit_note, error
             FROM staged_sends WHERE id = ?",
        )
        .bind(staged_id.to_string())
        .fetch_optional(self.reader())
        .await?
        .ok_or(CoreError::NotFound)?;
        let staged = staged_send_from_row(&row)?;
        if !scope.allows_instance(staged.organization_id, staged.tenant_id, staged.instance_id) {
            return Err(CoreError::Forbidden);
        }
        Ok(staged)
    }

    pub async fn list_staged_sends(
        &self,
        scope: AuthScope,
        status: Option<StagedSendStatus>,
    ) -> Result<Vec<StagedSend>> {
        let rows = match (scope, status) {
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
                Some(status),
            ) => {
                sqlx::query(
                    "SELECT id, organization_id, tenant_id, instance_id, to_jid, body, status,
                            created_by_token_id, created_at, updated_at, edit_note, error
                     FROM staged_sends
                     WHERE organization_id = ? AND tenant_id = ? AND status = ?
                     ORDER BY created_at",
                )
                .bind(organization_id.to_string())
                .bind(tenant_id.to_string())
                .bind(status.as_str())
                .fetch_all(self.reader())
                .await?
            }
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
                None,
            ) => {
                sqlx::query(
                    "SELECT id, organization_id, tenant_id, instance_id, to_jid, body, status,
                            created_by_token_id, created_at, updated_at, edit_note, error
                     FROM staged_sends
                     WHERE organization_id = ? AND tenant_id = ?
                     ORDER BY created_at",
                )
                .bind(organization_id.to_string())
                .bind(tenant_id.to_string())
                .fetch_all(self.reader())
                .await?
            }
            (AuthScope::Overseer { organization_id }, Some(status)) => {
                sqlx::query(
                    "SELECT id, organization_id, tenant_id, instance_id, to_jid, body, status,
                            created_by_token_id, created_at, updated_at, edit_note, error
                     FROM staged_sends
                     WHERE organization_id = ? AND status = ?
                     ORDER BY created_at",
                )
                .bind(organization_id.to_string())
                .bind(status.as_str())
                .fetch_all(self.reader())
                .await?
            }
            (AuthScope::Overseer { organization_id }, None) => {
                sqlx::query(
                    "SELECT id, organization_id, tenant_id, instance_id, to_jid, body, status,
                            created_by_token_id, created_at, updated_at, edit_note, error
                     FROM staged_sends
                     WHERE organization_id = ?
                     ORDER BY created_at",
                )
                .bind(organization_id.to_string())
                .fetch_all(self.reader())
                .await?
            }
        };
        let mut sends: Vec<StagedSend> = rows
            .iter()
            .map(staged_send_from_row)
            .collect::<Result<_>>()?;
        if let Some(instance_id) = scope.instance_id() {
            sends.retain(|send| send.instance_id == instance_id);
        }
        Ok(sends)
    }

    pub async fn request_staged_send_edit(
        &self,
        scope: AuthScope,
        staged_id: StagedSendId,
        note: &str,
    ) -> Result<StagedSend> {
        if !scope.can_administer() {
            return Err(CoreError::Forbidden);
        }
        let staged = self.get_staged_send(scope, staged_id).await?;
        if staged.status != StagedSendStatus::Draft {
            return Err(CoreError::Conflict(format!(
                "staged send is {}, expected draft",
                staged.status.as_str()
            )));
        }
        let note = note.trim();
        if note.is_empty() {
            return Err(CoreError::Invalid("edit note is required".into()));
        }
        sqlx::query(
            "UPDATE staged_sends SET status = ?, edit_note = ?, updated_at = ?
             WHERE id = ? AND tenant_id = ? AND status = 'draft'",
        )
        .bind(StagedSendStatus::NeedsEdit.as_str())
        .bind(note)
        .bind(Utc::now().to_rfc3339())
        .bind(staged.id.to_string())
        .bind(staged.tenant_id.to_string())
        .execute(&self.writer)
        .await?;
        self.get_staged_send(scope, staged_id).await
    }

    /// Approve a draft and queue it in one write, so neither happens alone
    /// and a second approval cannot queue it twice.
    pub async fn approve_staged_send(
        &self,
        scope: AuthScope,
        staged_id: StagedSendId,
    ) -> Result<StagedSend> {
        self.decide_staged_send(scope, staged_id, true).await
    }

    /// Reject a draft, or clear one that could not be sent.
    pub async fn reject_staged_send(
        &self,
        scope: AuthScope,
        staged_id: StagedSendId,
    ) -> Result<StagedSend> {
        self.decide_staged_send(scope, staged_id, false).await
    }

    async fn decide_staged_send(
        &self,
        scope: AuthScope,
        staged_id: StagedSendId,
        approve: bool,
    ) -> Result<StagedSend> {
        if !scope.can_administer() {
            return Err(CoreError::Forbidden);
        }
        let staged = self.get_staged_send(scope, staged_id).await?;
        let mut tx = self.writer.begin().await?;
        let updated = sqlx::query(if approve {
            "UPDATE staged_sends SET status = 'approved', updated_at = ?
             WHERE id = ? AND status = 'draft'"
        } else {
            "UPDATE staged_sends SET status = 'rejected', updated_at = ?
             WHERE id = ? AND status IN ('draft', 'failed')"
        })
        .bind(Utc::now().to_rfc3339())
        .bind(staged.id.to_string())
        .execute(&mut *tx)
        .await?;
        if updated.rows_affected() == 0 {
            return Err(CoreError::Conflict(format!(
                "staged send is {}, expected draft",
                staged.status.as_str()
            )));
        }
        if approve {
            crate::outreach::queue_staged_send(&mut tx, &staged).await?;
        }
        tx.commit().await?;
        self.get_staged_send(scope, staged_id).await
    }

    async fn assert_scope_exists(&self, scope: AuthScope) -> Result<()> {
        let org = sqlx::query("SELECT id FROM organizations WHERE id = ?")
            .bind(scope.organization_id().to_string())
            .fetch_optional(self.reader())
            .await?;
        if org.is_none() {
            return Err(CoreError::NotFound);
        }
        match scope {
            AuthScope::Tenant {
                organization_id,
                tenant_id,
            } => {
                let tenant =
                    sqlx::query("SELECT id FROM tenants WHERE id = ? AND organization_id = ?")
                        .bind(tenant_id.to_string())
                        .bind(organization_id.to_string())
                        .fetch_optional(self.reader())
                        .await?;
                if tenant.is_none() {
                    return Err(CoreError::NotFound);
                }
            }
            AuthScope::Instance {
                organization_id,
                tenant_id,
                instance_id,
            } => {
                let instance = sqlx::query(
                    "SELECT id FROM whatsapp_instances
                     WHERE id = ? AND tenant_id = ? AND organization_id = ?",
                )
                .bind(instance_id.to_string())
                .bind(tenant_id.to_string())
                .bind(organization_id.to_string())
                .fetch_optional(self.reader())
                .await?;
                if instance.is_none() {
                    return Err(CoreError::NotFound);
                }
            }
            AuthScope::Overseer { .. } => {}
        }
        Ok(())
    }
}

pub(crate) fn parse_id<T: FromStr>(raw: String) -> Result<T> {
    T::from_str(&raw).map_err(|_| CoreError::Invalid("invalid id in database".into()))
}

pub(crate) fn parse_time(raw: String) -> Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(&raw)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|_| CoreError::Invalid("invalid timestamp in database".into()))
}

fn organization_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<Organization> {
    Ok(Organization {
        id: parse_id(row.try_get::<String, _>("id")?)?,
        name: row.try_get("name")?,
        created_at: parse_time(row.try_get::<String, _>("created_at")?)?,
    })
}

fn tenant_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<Tenant> {
    Ok(Tenant {
        id: parse_id(row.try_get::<String, _>("id")?)?,
        organization_id: parse_id(row.try_get::<String, _>("organization_id")?)?,
        name: row.try_get("name")?,
        created_at: parse_time(row.try_get::<String, _>("created_at")?)?,
    })
}

fn instance_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<WhatsAppInstance> {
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
}

fn contact_note_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<ContactNote> {
    Ok(ContactNote {
        id: parse_id(row.try_get::<String, _>("id")?)?,
        organization_id: parse_id(row.try_get::<String, _>("organization_id")?)?,
        tenant_id: parse_id(row.try_get::<String, _>("tenant_id")?)?,
        instance_id: parse_id(row.try_get::<String, _>("instance_id")?)?,
        contact_jid: row.try_get("contact_jid")?,
        notes: row.try_get("notes")?,
        updated_at: parse_time(row.try_get::<String, _>("updated_at")?)?,
    })
}

fn staged_send_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<StagedSend> {
    let status_raw: String = row.try_get("status")?;
    let status = StagedSendStatus::parse(&status_raw)
        .ok_or_else(|| CoreError::Invalid("invalid staged send status in database".into()))?;
    Ok(StagedSend {
        id: parse_id(row.try_get::<String, _>("id")?)?,
        organization_id: parse_id(row.try_get::<String, _>("organization_id")?)?,
        tenant_id: parse_id(row.try_get::<String, _>("tenant_id")?)?,
        instance_id: parse_id(row.try_get::<String, _>("instance_id")?)?,
        to_jid: row.try_get("to_jid")?,
        body: row.try_get("body")?,
        status,
        created_by_token_id: parse_id(row.try_get::<String, _>("created_by_token_id")?)?,
        created_at: parse_time(row.try_get::<String, _>("created_at")?)?,
        updated_at: parse_time(row.try_get::<String, _>("updated_at")?)?,
        edit_note: row.try_get("edit_note").ok().flatten(),
        error: row.try_get("error")?,
    })
}

fn audit_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<AuditLog> {
    let tenant_raw: Option<String> = row.try_get("tenant_id")?;
    let details_raw: String = row.try_get("details")?;
    let instance_raw: Option<String> = row.try_get("instance_id").ok().flatten();
    Ok(AuditLog {
        id: parse_id(row.try_get::<String, _>("id")?)?,
        organization_id: parse_id(row.try_get::<String, _>("organization_id")?)?,
        tenant_id: tenant_raw.map(parse_id).transpose()?,
        actor_token_id: parse_id(row.try_get::<String, _>("actor_token_id")?)?,
        action: row.try_get("action")?,
        resource_type: row.try_get("resource_type")?,
        resource_id: row.try_get("resource_id")?,
        details: serde_json::from_str(&details_raw).unwrap_or_else(|_| json!({})),
        outcome: row
            .try_get::<String, _>("outcome")
            .unwrap_or_else(|_| "allowed".into()),
        instance_id: instance_raw.map(parse_id).transpose()?,
        created_at: parse_time(row.try_get::<String, _>("created_at")?)?,
    })
}

fn token_metadata_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<TokenMetadata> {
    let organization_id = parse_id::<OrganizationId>(row.try_get::<String, _>("organization_id")?)?;
    let scope_kind: String = row.try_get("scope_kind")?;
    let tenant_raw: Option<String> = row.try_get("tenant_id")?;
    let instance_raw: Option<String> = row.try_get("instance_id")?;
    let scope = match scope_kind.as_str() {
        "overseer" => AuthScope::Overseer { organization_id },
        "tenant" => AuthScope::Tenant {
            organization_id,
            tenant_id: parse_id(
                tenant_raw
                    .ok_or_else(|| CoreError::Invalid("tenant token missing tenant_id".into()))?,
            )?,
        },
        "instance" => {
            AuthScope::Instance {
                organization_id,
                tenant_id: parse_id(tenant_raw.ok_or_else(|| {
                    CoreError::Invalid("instance token missing tenant_id".into())
                })?)?,
                instance_id: parse_id(instance_raw.ok_or_else(|| {
                    CoreError::Invalid("instance token missing instance_id".into())
                })?)?,
            }
        }
        other => return Err(CoreError::Invalid(format!("unknown scope_kind {other}"))),
    };
    let expires_raw: Option<String> = row.try_get("expires_at")?;
    let last_used_raw: Option<String> = row.try_get("last_used_at")?;
    let revoked_raw: Option<String> = row.try_get("revoked_at")?;
    Ok(TokenMetadata {
        id: parse_id(row.try_get::<String, _>("id")?)?,
        name: row.try_get("name")?,
        token_prefix: row.try_get("token_prefix")?,
        scope,
        created_at: parse_time(row.try_get::<String, _>("created_at")?)?,
        expires_at: expires_raw.map(parse_time).transpose()?,
        last_used_at: last_used_raw.map(parse_time).transpose()?,
        revoked_at: revoked_raw.map(parse_time).transpose()?,
    })
}

fn token_prefix(raw: &str) -> String {
    raw.chars().take(12).collect()
}

fn decode_token_hash(hex_hash: &str) -> Result<[u8; 32]> {
    let bytes =
        hex::decode(hex_hash).map_err(|_| CoreError::Invalid("invalid token hash".into()))?;
    bytes
        .try_into()
        .map_err(|_| CoreError::Invalid("invalid token hash length".into()))
}

/// The name becomes a URL path segment and a session file name.
fn validate_engine_name(engine_name: &str) -> Result<()> {
    let allowed = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_');
    if engine_name.len() > 64 || !engine_name.bytes().all(allowed) {
        return Err(CoreError::Invalid(
            "engine_name may only contain letters, digits, `-` and `_`, up to 64 characters".into(),
        ));
    }
    Ok(())
}

fn is_engine_name_taken(err: &sqlx::Error) -> bool {
    err.as_database_error()
        .is_some_and(|err| err.message().contains("engine_name is already in use"))
}

pub(crate) fn is_unique_violation(err: &sqlx::Error) -> bool {
    match err {
        sqlx::Error::Database(db) => db.message().contains("UNIQUE"),
        _ => false,
    }
}

/// Well-known actor id used by the background outbound worker.
pub const WORKER_ACTOR_ID: &str = "00000000-0000-4000-8000-000000000003";

impl Store {
    pub async fn append_system_audit(
        &self,
        organization_id: OrganizationId,
        tenant_id: Option<TenantId>,
        action: &str,
        resource_type: &str,
        resource_id: Option<String>,
        details: serde_json::Value,
    ) -> Result<AuditLog> {
        let actor = AuthContext {
            token_id: parse_id(WORKER_ACTOR_ID.to_string())?,
            scope: match tenant_id {
                Some(tenant_id) => AuthScope::Tenant {
                    organization_id,
                    tenant_id,
                },
                None => AuthScope::Overseer { organization_id },
            },
        };
        self.append_audit(
            &actor,
            action,
            resource_type,
            resource_id,
            tenant_id,
            details,
        )
        .await
    }
}
