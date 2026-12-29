use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::ids::{
    AuditLogId, ContactNoteId, InstanceId, OrganizationId, StagedSendId, TenantId, TokenId,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Organization {
    pub id: OrganizationId,
    pub name: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Tenant {
    pub id: TenantId,
    pub organization_id: OrganizationId,
    pub name: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WhatsAppInstance {
    pub id: InstanceId,
    pub organization_id: OrganizationId,
    pub tenant_id: TenantId,
    pub name: String,
    pub engine_name: String,
    pub engine_kind: String,
    pub status: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScopeKind {
    Overseer,
    Tenant,
    Instance,
}

/// Resolved caller scope. Every repository query takes this value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AuthScope {
    Overseer {
        organization_id: OrganizationId,
    },
    Tenant {
        organization_id: OrganizationId,
        tenant_id: TenantId,
    },
    Instance {
        organization_id: OrganizationId,
        tenant_id: TenantId,
        instance_id: InstanceId,
    },
}

impl AuthScope {
    pub fn organization_id(self) -> OrganizationId {
        match self {
            Self::Overseer { organization_id }
            | Self::Tenant {
                organization_id, ..
            }
            | Self::Instance {
                organization_id, ..
            } => organization_id,
        }
    }

    pub fn tenant_id(self) -> Option<TenantId> {
        match self {
            Self::Overseer { .. } => None,
            Self::Tenant { tenant_id, .. } | Self::Instance { tenant_id, .. } => Some(tenant_id),
        }
    }

    pub fn instance_id(self) -> Option<InstanceId> {
        match self {
            Self::Instance { instance_id, .. } => Some(instance_id),
            _ => None,
        }
    }

    pub fn is_overseer(self) -> bool {
        matches!(self, Self::Overseer { .. })
    }

    pub fn is_instance_agent(self) -> bool {
        matches!(self, Self::Instance { .. })
    }

    /// Overseer and TenantAdmin may mutate fleet, tokens, and approvals.
    pub fn can_administer(self) -> bool {
        !self.is_instance_agent()
    }

    pub fn allows_organization(self, organization_id: OrganizationId) -> bool {
        self.organization_id() == organization_id
    }

    pub fn allows_tenant(self, organization_id: OrganizationId, tenant_id: TenantId) -> bool {
        match self {
            Self::Overseer {
                organization_id: org,
            } => org == organization_id,
            Self::Tenant {
                organization_id: org,
                tenant_id: tid,
            }
            | Self::Instance {
                organization_id: org,
                tenant_id: tid,
                ..
            } => org == organization_id && tid == tenant_id,
        }
    }

    pub fn allows_instance(
        self,
        organization_id: OrganizationId,
        tenant_id: TenantId,
        instance_id: InstanceId,
    ) -> bool {
        if !self.allows_tenant(organization_id, tenant_id) {
            return false;
        }
        match self.instance_id() {
            Some(scoped) => scoped == instance_id,
            None => true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScopedToken {
    pub id: TokenId,
    #[serde(skip_serializing)]
    pub token_hash: String,
    pub scope: AuthScope,
    pub name: String,
    pub token_prefix: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
}

/// Token metadata safe to list. Never includes the raw secret or full hash.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenMetadata {
    pub id: TokenId,
    pub name: String,
    pub token_prefix: String,
    pub scope: AuthScope,
    pub created_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct IssuedToken {
    pub record: ScopedToken,
    /// Raw bearer secret. Returned once at issuance and never stored.
    pub raw_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuditLog {
    pub id: AuditLogId,
    pub organization_id: OrganizationId,
    pub tenant_id: Option<TenantId>,
    pub actor_token_id: TokenId,
    pub action: String,
    pub resource_type: String,
    pub resource_id: Option<String>,
    pub details: serde_json::Value,
    pub outcome: String,
    pub instance_id: Option<InstanceId>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default)]
pub struct AuditLogFilter {
    pub tenant_id: Option<TenantId>,
    pub outcome: Option<String>,
    pub action: Option<String>,
    pub instance_id: Option<InstanceId>,
    pub page: crate::page::Page,
}

#[derive(Debug, Clone, Copy)]
pub struct AuthContext {
    pub token_id: TokenId,
    pub scope: AuthScope,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContactNote {
    pub id: ContactNoteId,
    pub organization_id: OrganizationId,
    pub tenant_id: TenantId,
    pub instance_id: InstanceId,
    pub contact_jid: String,
    pub notes: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StagedSendStatus {
    Draft,
    NeedsEdit,
    Approved,
    Rejected,
    Sent,
    /// Approved, but it could not be sent. `StagedSend::error` says why.
    Failed,
}

impl StagedSendStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::NeedsEdit => "needs_edit",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Sent => "sent",
            Self::Failed => "failed",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "draft" => Some(Self::Draft),
            "needs_edit" => Some(Self::NeedsEdit),
            "approved" => Some(Self::Approved),
            "rejected" => Some(Self::Rejected),
            "sent" => Some(Self::Sent),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StagedSend {
    pub id: StagedSendId,
    pub organization_id: OrganizationId,
    pub tenant_id: TenantId,
    pub instance_id: InstanceId,
    pub to_jid: String,
    pub body: String,
    pub status: StagedSendStatus,
    pub created_by_token_id: TokenId,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub edit_note: Option<String>,
    pub error: Option<String>,
}
