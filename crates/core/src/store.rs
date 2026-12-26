use chrono::{DateTime, Utc};
use serde_json::json;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{Row, SqlitePool};
use std::collections::HashMap;
use std::str::FromStr;
use std::sync::{Arc, RwLock};

use crate::auth::{generate_token, hash_token};
use crate::error::{CoreError, Result};
use crate::ids::{
    AuditLogId, ContactNoteId, InstanceId, OrganizationId, StagedSendId, TenantId, TokenId,
};
use crate::inbox::WebhookInstanceAuth;
use crate::models::{
    AuditLog, AuthContext, AuthScope, ContactNote, IssuedToken, Organization, ScopeKind,
    ScopedToken, StagedSend, StagedSendStatus, Tenant, WhatsAppInstance,
};

const AUTH_CACHE_CAPACITY: usize = 4096;

#[derive(Clone)]
pub struct Store {
    pool: SqlitePool,
    auth_cache: Arc<RwLock<HashMap<String, AuthContext>>>,
    webhook_cache: Arc<RwLock<HashMap<InstanceId, WebhookInstanceAuth>>>,
}

impl Store {
    pub async fn connect(database_url: &str) -> Result<Self> {
        let memory = database_url.contains(":memory:");
        let mut options = SqliteConnectOptions::from_str(database_url)
            .map_err(CoreError::Database)?
            .create_if_missing(true)
            .foreign_keys(true)
            .busy_timeout(std::time::Duration::from_secs(5))
            .synchronous(SqliteSynchronous::Normal)
            .pragma("cache_size", "-16000")
            .pragma("temp_store", "MEMORY");
        if !memory {
            options = options
                .journal_mode(SqliteJournalMode::Wal)
                .pragma("mmap_size", "67108864");
        }
        // WAL allows concurrent readers while writes stay serialized on one
        // SQLite writer. Keep in-memory pools single-connection.
        let max_connections = if memory { 1 } else { 8 };
        let pool = SqlitePoolOptions::new()
            .max_connections(max_connections)
            .connect_with(options)
            .await?;
        let store = Self {
            pool,
            auth_cache: Arc::new(RwLock::new(HashMap::new())),
            webhook_cache: Arc::new(RwLock::new(HashMap::new())),
        };
        store.migrate().await?;
        Ok(store)
    }

    pub async fn connect_memory() -> Result<Self> {
        Self::connect("sqlite::memory:").await
    }

    pub async fn migrate(&self) -> Result<()> {
        sqlx::migrate!("./migrations").run(&self.pool).await?;
        Ok(())
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    pub async fn organization_count(&self) -> Result<i64> {
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM organizations")
            .fetch_one(&self.pool)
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
            .execute(&self.pool)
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
        .execute(&self.pool)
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
        let instance = WhatsAppInstance {
            id: InstanceId::new(),
            organization_id,
            tenant_id,
            name: name.to_string(),
            engine_name: engine_name.to_string(),
            status: "unknown".to_string(),
            created_at: Utc::now(),
        };
        sqlx::query(
            "INSERT INTO whatsapp_instances
             (id, organization_id, tenant_id, name, engine_name, status, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(instance.id.to_string())
        .bind(instance.organization_id.to_string())
        .bind(instance.tenant_id.to_string())
        .bind(&instance.name)
        .bind(&instance.engine_name)
        .bind(&instance.status)
        .bind(instance.created_at.to_rfc3339())
        .execute(&self.pool)
        .await?;
        Ok(instance)
    }

    pub async fn issue_token(&self, scope: AuthScope) -> Result<IssuedToken> {
        self.assert_scope_exists(scope).await?;
        let raw_token = generate_token();
        let record = ScopedToken {
            id: TokenId::new(),
            token_hash: hash_token(&raw_token),
            scope,
            created_at: Utc::now(),
            revoked_at: None,
        };
        let (kind, tenant_id) = match scope {
            AuthScope::Overseer { .. } => (ScopeKind::Overseer, None),
            AuthScope::Tenant { tenant_id, .. } => (ScopeKind::Tenant, Some(tenant_id)),
        };
        sqlx::query(
            "INSERT INTO scoped_tokens
             (id, token_hash, scope_kind, organization_id, tenant_id, created_at, revoked_at)
             VALUES (?, ?, ?, ?, ?, ?, NULL)",
        )
        .bind(record.id.to_string())
        .bind(&record.token_hash)
        .bind(match kind {
            ScopeKind::Overseer => "overseer",
            ScopeKind::Tenant => "tenant",
        })
        .bind(scope.organization_id().to_string())
        .bind(tenant_id.map(|id| id.to_string()))
        .bind(record.created_at.to_rfc3339())
        .execute(&self.pool)
        .await?;
        Ok(IssuedToken { record, raw_token })
    }

    pub async fn resolve_bearer(&self, raw_token: &str) -> Result<AuthContext> {
        if raw_token.is_empty() {
            return Err(CoreError::Unauthorized);
        }
        let token_hash = hash_token(raw_token);
        if let Some(cached) = self.cached_auth(&token_hash) {
            return Ok(cached);
        }
        let row = sqlx::query(
            "SELECT id, scope_kind, organization_id, tenant_id, revoked_at
             FROM scoped_tokens WHERE token_hash = ?",
        )
        .bind(&token_hash)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Err(CoreError::Unauthorized);
        };
        let revoked_at: Option<String> = row.try_get("revoked_at")?;
        if revoked_at.is_some() {
            self.invalidate_auth_hash(&token_hash);
            return Err(CoreError::Unauthorized);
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
            other => {
                return Err(CoreError::Invalid(format!("unknown scope_kind {other}")));
            }
        };
        let context = AuthContext { token_id, scope };
        self.cache_auth(token_hash, context);
        Ok(context)
    }

    /// Revoke a scoped token and drop any cached authorization immediately.
    pub async fn revoke_token(&self, token_id: TokenId) -> Result<()> {
        let row = sqlx::query("SELECT token_hash FROM scoped_tokens WHERE id = ?")
            .bind(token_id.to_string())
            .fetch_optional(&self.pool)
            .await?
            .ok_or(CoreError::NotFound)?;
        let token_hash: String = row.try_get("token_hash")?;
        sqlx::query("UPDATE scoped_tokens SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL")
            .bind(Utc::now().to_rfc3339())
            .bind(token_id.to_string())
            .execute(&self.pool)
            .await?;
        self.invalidate_auth_hash(&token_hash);
        Ok(())
    }

    fn cached_auth(&self, token_hash: &str) -> Option<AuthContext> {
        self.auth_cache
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(token_hash)
            .copied()
    }

    fn cache_auth(&self, token_hash: String, context: AuthContext) {
        let mut cache = self
            .auth_cache
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if cache.len() >= AUTH_CACHE_CAPACITY && !cache.contains_key(&token_hash) {
            cache.clear();
        }
        cache.insert(token_hash, context);
    }

    fn invalidate_auth_hash(&self, token_hash: &str) {
        self.auth_cache
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(token_hash);
    }

    pub(crate) fn cached_webhook_auth(
        &self,
        instance_id: InstanceId,
    ) -> Option<WebhookInstanceAuth> {
        self.webhook_cache
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&instance_id)
            .cloned()
    }

    pub(crate) fn cache_webhook_auth(&self, instance_id: InstanceId, auth: WebhookInstanceAuth) {
        let mut cache = self
            .webhook_cache
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if cache.len() >= AUTH_CACHE_CAPACITY && !cache.contains_key(&instance_id) {
            cache.clear();
        }
        cache.insert(instance_id, auth);
    }

    pub(crate) fn invalidate_webhook_auth(&self, instance_id: InstanceId) {
        self.webhook_cache
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&instance_id);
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
            "SELECT id, organization_id, tenant_id, name, engine_name, status, created_at
             FROM whatsapp_instances WHERE id IN (",
        );
        {
            let mut separated = builder.separated(", ");
            for id in ids {
                separated.push_bind(id.to_string());
            }
        }
        builder.push(")");
        let rows = builder.build().fetch_all(&self.pool).await?;
        for row in rows {
            let instance = instance_from_row(&row)?;
            found.insert(instance.id, instance);
        }
        Ok(found)
    }

    pub async fn get_organization(&self, scope: AuthScope) -> Result<Organization> {
        let row = sqlx::query("SELECT id, name, created_at FROM organizations WHERE id = ?")
            .bind(scope.organization_id().to_string())
            .fetch_optional(&self.pool)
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
                .fetch_all(&self.pool)
                .await?
            }
            AuthScope::Tenant {
                organization_id,
                tenant_id,
            } => {
                sqlx::query(
                    "SELECT id, organization_id, name, created_at
                     FROM tenants WHERE organization_id = ? AND id = ?",
                )
                .bind(organization_id.to_string())
                .bind(tenant_id.to_string())
                .fetch_all(&self.pool)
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
        .fetch_optional(&self.pool)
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
                    },
                    requested,
                ) => {
                    if requested.is_some_and(|id| id != tenant_id) {
                        return Err(CoreError::Forbidden);
                    }
                    sqlx::query(
                    "SELECT id, organization_id, tenant_id, name, engine_name, status, created_at
                     FROM whatsapp_instances
                     WHERE organization_id = ? AND tenant_id = ?
                     ORDER BY created_at",
                )
                .bind(organization_id.to_string())
                .bind(tenant_id.to_string())
                .fetch_all(&self.pool)
                .await?
                }
                (AuthScope::Overseer { organization_id }, Some(tenant_id)) => sqlx::query(
                    "SELECT id, organization_id, tenant_id, name, engine_name, status, created_at
                     FROM whatsapp_instances
                     WHERE organization_id = ? AND tenant_id = ?
                     ORDER BY created_at",
                )
                .bind(organization_id.to_string())
                .bind(tenant_id.to_string())
                .fetch_all(&self.pool)
                .await?,
                (AuthScope::Overseer { organization_id }, None) => sqlx::query(
                    "SELECT id, organization_id, tenant_id, name, engine_name, status, created_at
                     FROM whatsapp_instances
                     WHERE organization_id = ?
                     ORDER BY created_at",
                )
                .bind(organization_id.to_string())
                .fetch_all(&self.pool)
                .await?,
            };
        rows.iter().map(instance_from_row).collect()
    }

    /// Resolve an instance by typed ID, then enforce the caller's scope.
    pub async fn get_instance(
        &self,
        scope: AuthScope,
        instance_id: InstanceId,
    ) -> Result<WhatsAppInstance> {
        let row = sqlx::query(
            "SELECT id, organization_id, tenant_id, name, engine_name, status, created_at
             FROM whatsapp_instances WHERE id = ?",
        )
        .bind(instance_id.to_string())
        .fetch_optional(&self.pool)
        .await?
        .ok_or(CoreError::NotFound)?;
        let instance = instance_from_row(&row)?;
        if !scope.allows_organization(instance.organization_id) {
            return Err(CoreError::Forbidden);
        }
        if !scope.allows_tenant(instance.organization_id, instance.tenant_id) {
            return Err(CoreError::Forbidden);
        }
        Ok(instance)
    }

    pub async fn create_instance(
        &self,
        scope: AuthScope,
        tenant_id: TenantId,
        name: &str,
        engine_name: &str,
    ) -> Result<WhatsAppInstance> {
        let tenant = self.get_tenant(scope, tenant_id).await?;
        if name.trim().is_empty() || engine_name.trim().is_empty() {
            return Err(CoreError::Invalid(
                "instance name and engine_name are required".into(),
            ));
        }
        match self
            .insert_instance(
                tenant.organization_id,
                tenant.id,
                name.trim(),
                engine_name.trim(),
            )
            .await
        {
            Ok(instance) => Ok(instance),
            Err(CoreError::Database(err)) if is_unique_violation(&err) => Err(CoreError::Conflict(
                "engine_name already exists in this organization".into(),
            )),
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
        let entry = AuditLog {
            id: AuditLogId::new(),
            organization_id: actor.scope.organization_id(),
            tenant_id: tenant_id.or(actor.scope.tenant_id()),
            actor_token_id: actor.token_id,
            action: action.to_string(),
            resource_type: resource_type.to_string(),
            resource_id,
            details,
            created_at: Utc::now(),
        };
        sqlx::query(
            "INSERT INTO audit_logs
             (id, organization_id, tenant_id, actor_token_id, action, resource_type, resource_id, details, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(entry.id.to_string())
        .bind(entry.organization_id.to_string())
        .bind(entry.tenant_id.map(|id| id.to_string()))
        .bind(entry.actor_token_id.to_string())
        .bind(&entry.action)
        .bind(&entry.resource_type)
        .bind(&entry.resource_id)
        .bind(serde_json::to_string(&entry.details).unwrap_or_else(|_| "{}".into()))
        .bind(entry.created_at.to_rfc3339())
        .execute(&self.pool)
        .await?;
        Ok(entry)
    }

    pub async fn list_audit_logs(&self, scope: AuthScope) -> Result<Vec<AuditLog>> {
        let rows = match scope {
            AuthScope::Overseer { organization_id } => {
                sqlx::query(
                    "SELECT id, organization_id, tenant_id, actor_token_id, action,
                            resource_type, resource_id, details, created_at
                     FROM audit_logs WHERE organization_id = ?
                     ORDER BY created_at",
                )
                .bind(organization_id.to_string())
                .fetch_all(&self.pool)
                .await?
            }
            AuthScope::Tenant {
                organization_id,
                tenant_id,
            } => {
                sqlx::query(
                    "SELECT id, organization_id, tenant_id, actor_token_id, action,
                            resource_type, resource_id, details, created_at
                     FROM audit_logs
                     WHERE organization_id = ? AND tenant_id = ?
                     ORDER BY created_at",
                )
                .bind(organization_id.to_string())
                .bind(tenant_id.to_string())
                .fetch_all(&self.pool)
                .await?
            }
        };
        rows.iter().map(audit_from_row).collect()
    }

    pub async fn issue_token_for_caller(
        &self,
        actor: AuthScope,
        requested: AuthScope,
    ) -> Result<IssuedToken> {
        if !actor.is_overseer() {
            return Err(CoreError::Forbidden);
        }
        if requested.organization_id() != actor.organization_id() {
            return Err(CoreError::Forbidden);
        }
        if let AuthScope::Tenant { tenant_id, .. } = requested {
            self.get_tenant(actor, tenant_id).await?;
        }
        self.issue_token(requested).await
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
        .fetch_optional(&self.pool)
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
        .execute(&self.pool)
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
        .fetch_optional(&self.pool)
        .await?;
        let now = Utc::now();
        if let Some(row) = existing {
            let id = parse_id::<ContactNoteId>(row.try_get::<String, _>("id")?)?;
            sqlx::query("UPDATE contact_notes SET notes = ?, updated_at = ? WHERE id = ?")
                .bind(notes)
                .bind(now.to_rfc3339())
                .bind(id.to_string())
                .execute(&self.pool)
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
        .execute(&self.pool)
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
        .fetch_optional(&self.pool)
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
        };
        sqlx::query(
            "INSERT INTO staged_sends
             (id, organization_id, tenant_id, instance_id, to_jid, body, status,
              created_by_token_id, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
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
        .execute(&self.pool)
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
                    created_by_token_id, created_at, updated_at
             FROM staged_sends WHERE id = ?",
        )
        .bind(staged_id.to_string())
        .fetch_optional(&self.pool)
        .await?
        .ok_or(CoreError::NotFound)?;
        let staged = staged_send_from_row(&row)?;
        if !scope.allows_tenant(staged.organization_id, staged.tenant_id) {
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
                },
                Some(status),
            ) => {
                sqlx::query(
                    "SELECT id, organization_id, tenant_id, instance_id, to_jid, body, status,
                            created_by_token_id, created_at, updated_at
                     FROM staged_sends
                     WHERE organization_id = ? AND tenant_id = ? AND status = ?
                     ORDER BY created_at",
                )
                .bind(organization_id.to_string())
                .bind(tenant_id.to_string())
                .bind(status.as_str())
                .fetch_all(&self.pool)
                .await?
            }
            (
                AuthScope::Tenant {
                    organization_id,
                    tenant_id,
                },
                None,
            ) => {
                sqlx::query(
                    "SELECT id, organization_id, tenant_id, instance_id, to_jid, body, status,
                            created_by_token_id, created_at, updated_at
                     FROM staged_sends
                     WHERE organization_id = ? AND tenant_id = ?
                     ORDER BY created_at",
                )
                .bind(organization_id.to_string())
                .bind(tenant_id.to_string())
                .fetch_all(&self.pool)
                .await?
            }
            (AuthScope::Overseer { organization_id }, Some(status)) => {
                sqlx::query(
                    "SELECT id, organization_id, tenant_id, instance_id, to_jid, body, status,
                            created_by_token_id, created_at, updated_at
                     FROM staged_sends
                     WHERE organization_id = ? AND status = ?
                     ORDER BY created_at",
                )
                .bind(organization_id.to_string())
                .bind(status.as_str())
                .fetch_all(&self.pool)
                .await?
            }
            (AuthScope::Overseer { organization_id }, None) => {
                sqlx::query(
                    "SELECT id, organization_id, tenant_id, instance_id, to_jid, body, status,
                            created_by_token_id, created_at, updated_at
                     FROM staged_sends
                     WHERE organization_id = ?
                     ORDER BY created_at",
                )
                .bind(organization_id.to_string())
                .fetch_all(&self.pool)
                .await?
            }
        };
        rows.iter().map(staged_send_from_row).collect()
    }

    pub async fn set_staged_send_status(
        &self,
        scope: AuthScope,
        staged_id: StagedSendId,
        from: StagedSendStatus,
        to: StagedSendStatus,
    ) -> Result<StagedSend> {
        let staged = self.get_staged_send(scope, staged_id).await?;
        if staged.status != from {
            return Err(CoreError::Conflict(format!(
                "staged send is {}, expected {}",
                staged.status.as_str(),
                from.as_str()
            )));
        }
        let result = sqlx::query(
            "UPDATE staged_sends SET status = ?, updated_at = ?
             WHERE id = ? AND tenant_id = ? AND status = ?",
        )
        .bind(to.as_str())
        .bind(Utc::now().to_rfc3339())
        .bind(staged.id.to_string())
        .bind(staged.tenant_id.to_string())
        .bind(from.as_str())
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 0 {
            return Err(CoreError::Conflict(
                "staged send status changed concurrently".into(),
            ));
        }
        self.get_staged_send(scope, staged_id).await
    }

    async fn assert_scope_exists(&self, scope: AuthScope) -> Result<()> {
        let org = sqlx::query("SELECT id FROM organizations WHERE id = ?")
            .bind(scope.organization_id().to_string())
            .fetch_optional(&self.pool)
            .await?;
        if org.is_none() {
            return Err(CoreError::NotFound);
        }
        if let AuthScope::Tenant {
            organization_id,
            tenant_id,
        } = scope
        {
            let tenant = sqlx::query("SELECT id FROM tenants WHERE id = ? AND organization_id = ?")
                .bind(tenant_id.to_string())
                .bind(organization_id.to_string())
                .fetch_optional(&self.pool)
                .await?;
            if tenant.is_none() {
                return Err(CoreError::NotFound);
            }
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
    })
}

fn audit_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<AuditLog> {
    let tenant_raw: Option<String> = row.try_get("tenant_id")?;
    let details_raw: String = row.try_get("details")?;
    Ok(AuditLog {
        id: parse_id(row.try_get::<String, _>("id")?)?,
        organization_id: parse_id(row.try_get::<String, _>("organization_id")?)?,
        tenant_id: tenant_raw.map(parse_id).transpose()?,
        actor_token_id: parse_id(row.try_get::<String, _>("actor_token_id")?)?,
        action: row.try_get("action")?,
        resource_type: row.try_get("resource_type")?,
        resource_id: row.try_get("resource_id")?,
        details: serde_json::from_str(&details_raw).unwrap_or_else(|_| json!({})),
        created_at: parse_time(row.try_get::<String, _>("created_at")?)?,
    })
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
