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
    pub status: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScopeKind {
    Overseer,
    Tenant,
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
}

impl AuthScope {
    pub fn organization_id(self) -> OrganizationId {
        match self {
            Self::Overseer { organization_id }
            | Self::Tenant {
                organization_id, ..
            } => organization_id,
        }
    }

    pub fn tenant_id(self) -> Option<TenantId> {
        match self {
            Self::Overseer { .. } => None,
            Self::Tenant { tenant_id, .. } => Some(tenant_id),
        }
    }

    pub fn is_overseer(self) -> bool {
        matches!(self, Self::Overseer { .. })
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
            } => org == organization_id && tid == tenant_id,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScopedToken {
    pub id: TokenId,
    pub token_hash: String,
    pub scope: AuthScope,
    pub created_at: DateTime<Utc>,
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
    pub created_at: DateTime<Utc>,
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
    Approved,
    Rejected,
    Sent,
}

impl StagedSendStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Sent => "sent",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "draft" => Some(Self::Draft),
            "approved" => Some(Self::Approved),
            "rejected" => Some(Self::Rejected),
            "sent" => Some(Self::Sent),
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
}
