//! Content calendar slot state machine.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::error::{CoreError, Result};
use crate::ids::{CalendarSlotId, InstanceId, OrganizationId, OutboundJobId, TenantId};
use crate::models::AuthScope;
use crate::outreach::{idempotency_key, job_from_row, OutboundJob};
use crate::store::{is_unique_violation, parse_id, parse_time, Store};

/// `idea -> drafted -> approved -> queued -> sent | failed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalendarSlotStatus {
    Idea,
    Drafted,
    Approved,
    Queued,
    Sent,
    Failed,
}

impl CalendarSlotStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idea => "idea",
            Self::Drafted => "drafted",
            Self::Approved => "approved",
            Self::Queued => "queued",
            Self::Sent => "sent",
            Self::Failed => "failed",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "idea" => Ok(Self::Idea),
            "drafted" => Ok(Self::Drafted),
            "approved" => Ok(Self::Approved),
            "queued" => Ok(Self::Queued),
            "sent" => Ok(Self::Sent),
            "failed" => Ok(Self::Failed),
            other => Err(CoreError::Invalid(format!(
                "unknown calendar slot status {other}"
            ))),
        }
    }

    pub fn can_transition(self, to: Self) -> bool {
        matches!(
            (self, to),
            (Self::Idea, Self::Drafted)
                | (Self::Drafted, Self::Approved)
                | (Self::Drafted, Self::Idea)
                | (Self::Approved, Self::Queued)
                | (Self::Queued, Self::Sent)
                | (Self::Queued, Self::Failed)
        )
    }

    pub fn worker_may_claim(self) -> bool {
        matches!(self, Self::Approved | Self::Queued)
    }

    pub fn can_reschedule(self) -> bool {
        matches!(self, Self::Idea | Self::Drafted | Self::Approved)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CalendarSlot {
    pub id: CalendarSlotId,
    pub organization_id: OrganizationId,
    pub tenant_id: TenantId,
    pub instance_id: InstanceId,
    pub recipient: String,
    pub title: String,
    pub body: Option<String>,
    pub status: CalendarSlotStatus,
    pub scheduled_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct PlanSlotInput {
    pub instance_id: InstanceId,
    pub recipient: String,
    pub title: String,
    pub scheduled_at: DateTime<Utc>,
}

impl Store {
    pub async fn plan_calendar_slots(
        &self,
        scope: AuthScope,
        tenant_id: TenantId,
        slots: &[PlanSlotInput],
    ) -> Result<Vec<CalendarSlot>> {
        if slots.is_empty() {
            return Err(CoreError::Invalid("at least one slot is required".into()));
        }
        let tenant = self.get_tenant(scope, tenant_id).await?;
        let mut planned = Vec::new();
        for input in slots {
            if input.title.trim().is_empty() || input.recipient.trim().is_empty() {
                return Err(CoreError::Invalid(
                    "slot title and recipient are required".into(),
                ));
            }
            let instance = self.get_instance(scope, input.instance_id).await?;
            if instance.tenant_id != tenant.id {
                return Err(CoreError::Forbidden);
            }
            let now = Utc::now();
            let slot = CalendarSlot {
                id: CalendarSlotId::new(),
                organization_id: tenant.organization_id,
                tenant_id: tenant.id,
                instance_id: instance.id,
                recipient: input.recipient.trim().to_string(),
                title: input.title.trim().to_string(),
                body: None,
                status: CalendarSlotStatus::Idea,
                scheduled_at: input.scheduled_at,
                created_at: now,
                updated_at: now,
            };
            sqlx::query(
                "INSERT INTO content_calendar_slots
                 (id, organization_id, tenant_id, instance_id, recipient, title, body, status,
                  scheduled_at, created_at, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?, NULL, 'idea', ?, ?, ?)",
            )
            .bind(slot.id.to_string())
            .bind(slot.organization_id.to_string())
            .bind(slot.tenant_id.to_string())
            .bind(slot.instance_id.to_string())
            .bind(&slot.recipient)
            .bind(&slot.title)
            .bind(slot.scheduled_at.to_rfc3339())
            .bind(slot.created_at.to_rfc3339())
            .bind(slot.updated_at.to_rfc3339())
            .execute(self.pool())
            .await?;
            planned.push(slot);
        }
        Ok(planned)
    }

    pub async fn get_calendar_slot(
        &self,
        scope: AuthScope,
        slot_id: CalendarSlotId,
    ) -> Result<CalendarSlot> {
        let row = sqlx::query(
            "SELECT id, organization_id, tenant_id, instance_id, recipient, title, body, status,
                    scheduled_at, created_at, updated_at
             FROM content_calendar_slots WHERE id = ?",
        )
        .bind(slot_id.to_string())
        .fetch_optional(self.reader())
        .await?
        .ok_or(CoreError::NotFound)?;
        let slot = slot_from_row(&row)?;
        if !scope.allows_instance(slot.organization_id, slot.tenant_id, slot.instance_id) {
            return Err(CoreError::Forbidden);
        }
        Ok(slot)
    }

    pub async fn get_calendar(
        &self,
        scope: AuthScope,
        tenant_id: Option<TenantId>,
        from: Option<DateTime<Utc>>,
        to: Option<DateTime<Utc>>,
    ) -> Result<Vec<CalendarSlot>> {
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
                    "SELECT id, organization_id, tenant_id, instance_id, recipient, title, body, status,
                            scheduled_at, created_at, updated_at
                     FROM content_calendar_slots
                     WHERE organization_id = ? AND tenant_id = ?
                     ORDER BY scheduled_at",
                )
                .bind(organization_id.to_string())
                .bind(tenant_id.to_string())
                .fetch_all(self.reader())
                .await?
            }
            (AuthScope::Overseer { organization_id }, Some(tenant_id)) => {
                sqlx::query(
                    "SELECT id, organization_id, tenant_id, instance_id, recipient, title, body, status,
                            scheduled_at, created_at, updated_at
                     FROM content_calendar_slots
                     WHERE organization_id = ? AND tenant_id = ?
                     ORDER BY scheduled_at",
                )
                .bind(organization_id.to_string())
                .bind(tenant_id.to_string())
                .fetch_all(self.reader())
                .await?
            }
            (AuthScope::Overseer { organization_id }, None) => {
                sqlx::query(
                    "SELECT id, organization_id, tenant_id, instance_id, recipient, title, body, status,
                            scheduled_at, created_at, updated_at
                     FROM content_calendar_slots
                     WHERE organization_id = ?
                     ORDER BY scheduled_at",
                )
                .bind(organization_id.to_string())
                .fetch_all(self.reader())
                .await?
            }
        };
        let mut slots: Vec<CalendarSlot> = rows.iter().map(slot_from_row).collect::<Result<_>>()?;
        if let Some(from) = from {
            slots.retain(|slot| slot.scheduled_at >= from);
        }
        if let Some(to) = to {
            slots.retain(|slot| slot.scheduled_at <= to);
        }
        if let Some(instance_id) = scope.instance_id() {
            slots.retain(|slot| slot.instance_id == instance_id);
        }
        Ok(slots)
    }

    pub async fn draft_calendar_item(
        &self,
        scope: AuthScope,
        slot_id: CalendarSlotId,
        body: &str,
    ) -> Result<CalendarSlot> {
        if body.trim().is_empty() {
            return Err(CoreError::Invalid("calendar body is required".into()));
        }
        let slot = self.get_calendar_slot(scope, slot_id).await?;
        self.transition_calendar_slot(
            slot.tenant_id,
            slot.id,
            CalendarSlotStatus::Idea,
            CalendarSlotStatus::Drafted,
        )
        .await?;
        sqlx::query(
            "UPDATE content_calendar_slots
             SET body = ?, updated_at = ?
             WHERE id = ? AND tenant_id = ? AND status = 'drafted'",
        )
        .bind(body.trim())
        .bind(Utc::now().to_rfc3339())
        .bind(slot.id.to_string())
        .bind(slot.tenant_id.to_string())
        .execute(self.pool())
        .await?;
        self.get_calendar_slot(scope, slot_id).await
    }

    pub async fn reject_calendar_slot(
        &self,
        scope: AuthScope,
        slot_id: CalendarSlotId,
    ) -> Result<CalendarSlot> {
        let slot = self.get_calendar_slot(scope, slot_id).await?;
        self.transition_calendar_slot(
            slot.tenant_id,
            slot.id,
            CalendarSlotStatus::Drafted,
            CalendarSlotStatus::Idea,
        )
        .await?;
        sqlx::query(
            "UPDATE content_calendar_slots
             SET body = NULL, updated_at = ?
             WHERE id = ? AND tenant_id = ? AND status = 'idea'",
        )
        .bind(Utc::now().to_rfc3339())
        .bind(slot.id.to_string())
        .bind(slot.tenant_id.to_string())
        .execute(self.pool())
        .await?;
        self.get_calendar_slot(scope, slot_id).await
    }

    pub async fn request_calendar_edit(
        &self,
        scope: AuthScope,
        slot_id: CalendarSlotId,
        note: &str,
    ) -> Result<CalendarSlot> {
        if !scope.can_administer() {
            return Err(CoreError::Forbidden);
        }
        let slot = self.get_calendar_slot(scope, slot_id).await?;
        if slot.status != CalendarSlotStatus::Drafted {
            return Err(CoreError::Conflict(
                "only drafted calendar slots can be returned for edit".into(),
            ));
        }
        let note = note.trim();
        if note.is_empty() {
            return Err(CoreError::Invalid("edit note is required".into()));
        }
        self.transition_calendar_slot(
            slot.tenant_id,
            slot.id,
            CalendarSlotStatus::Drafted,
            CalendarSlotStatus::Idea,
        )
        .await?;
        sqlx::query(
            "UPDATE content_calendar_slots
             SET edit_note = ?, updated_at = ?
             WHERE id = ? AND tenant_id = ?",
        )
        .bind(note)
        .bind(Utc::now().to_rfc3339())
        .bind(slot.id.to_string())
        .bind(slot.tenant_id.to_string())
        .execute(self.pool())
        .await?;
        self.get_calendar_slot(scope, slot_id).await
    }

    pub async fn approve_calendar_slot(
        &self,
        scope: AuthScope,
        slot_id: CalendarSlotId,
    ) -> Result<CalendarSlot> {
        let slot = self.get_calendar_slot(scope, slot_id).await?;
        if slot.body.as_deref().unwrap_or("").trim().is_empty() {
            return Err(CoreError::Invalid(
                "calendar slot must be drafted before approval".into(),
            ));
        }
        self.transition_calendar_slot(
            slot.tenant_id,
            slot.id,
            CalendarSlotStatus::Drafted,
            CalendarSlotStatus::Approved,
        )
        .await?;
        let approved = self.get_calendar_slot(scope, slot_id).await?;
        self.enqueue_calendar_job(&approved).await?;
        Ok(approved)
    }

    pub async fn reschedule_slot(
        &self,
        scope: AuthScope,
        slot_id: CalendarSlotId,
        scheduled_at: DateTime<Utc>,
    ) -> Result<CalendarSlot> {
        let slot = self.get_calendar_slot(scope, slot_id).await?;
        if !slot.status.can_reschedule() {
            return Err(CoreError::Conflict(
                "queued, sent, or failed slots cannot be rescheduled".into(),
            ));
        }
        let result = sqlx::query(
            "UPDATE content_calendar_slots
             SET scheduled_at = ?, updated_at = ?
             WHERE id = ? AND tenant_id = ? AND status IN ('idea', 'drafted', 'approved')",
        )
        .bind(scheduled_at.to_rfc3339())
        .bind(Utc::now().to_rfc3339())
        .bind(slot.id.to_string())
        .bind(slot.tenant_id.to_string())
        .execute(self.pool())
        .await?;
        if result.rows_affected() == 0 {
            return Err(CoreError::Conflict(
                "calendar slot could not be rescheduled".into(),
            ));
        }
        self.get_calendar_slot(scope, slot_id).await
    }

    pub async fn transition_calendar_slot(
        &self,
        tenant_id: TenantId,
        slot_id: CalendarSlotId,
        from: CalendarSlotStatus,
        to: CalendarSlotStatus,
    ) -> Result<()> {
        if !from.can_transition(to) {
            return Err(CoreError::Conflict(format!(
                "illegal calendar transition {} -> {}",
                from.as_str(),
                to.as_str()
            )));
        }
        let result = sqlx::query(
            "UPDATE content_calendar_slots
             SET status = ?, updated_at = ?
             WHERE id = ? AND tenant_id = ? AND status = ?",
        )
        .bind(to.as_str())
        .bind(Utc::now().to_rfc3339())
        .bind(slot_id.to_string())
        .bind(tenant_id.to_string())
        .bind(from.as_str())
        .execute(self.pool())
        .await?;
        if result.rows_affected() == 0 {
            return Err(CoreError::Conflict(format!(
                "calendar transition {} -> {} rejected",
                from.as_str(),
                to.as_str()
            )));
        }
        Ok(())
    }

    async fn enqueue_calendar_job(&self, slot: &CalendarSlot) -> Result<()> {
        let body = slot
            .body
            .clone()
            .ok_or_else(|| CoreError::Invalid("calendar body is required".into()))?;
        let step_id = slot.id.to_string();
        let key = idempotency_key(slot.tenant_id, &slot.recipient, &step_id);
        let now = Utc::now().to_rfc3339();
        match sqlx::query(
            "INSERT INTO outbound_jobs
             (id, organization_id, tenant_id, instance_id, campaign_id, calendar_slot_id,
              step_id, recipient, body, idempotency_key, status, attempt_count, created_at, updated_at)
             VALUES (?, ?, ?, ?, NULL, ?, ?, ?, ?, ?, 'pending', 0, ?, ?)",
        )
        .bind(OutboundJobId::new().to_string())
        .bind(slot.organization_id.to_string())
        .bind(slot.tenant_id.to_string())
        .bind(slot.instance_id.to_string())
        .bind(slot.id.to_string())
        .bind(&step_id)
        .bind(&slot.recipient)
        .bind(&body)
        .bind(&key)
        .bind(&now)
        .bind(&now)
        .execute(self.pool())
        .await
        {
            Ok(_) => Ok(()),
            Err(err) if is_unique_violation(&err) => Ok(()),
            Err(err) => Err(err.into()),
        }
    }

    pub async fn list_jobs_for_slot(
        &self,
        tenant_id: TenantId,
        slot_id: CalendarSlotId,
    ) -> Result<Vec<OutboundJob>> {
        let rows = sqlx::query(
            "SELECT id, organization_id, tenant_id, instance_id, campaign_id, calendar_slot_id,
                    staged_send_id, step_id, recipient, body, idempotency_key, status, claimed_at, claimed_by,
                    provider_message_id, last_error, attempt_count, created_at, updated_at
             FROM outbound_jobs WHERE tenant_id = ? AND calendar_slot_id = ?",
        )
        .bind(tenant_id.to_string())
        .bind(slot_id.to_string())
        .fetch_all(self.reader())
        .await?;
        rows.iter().map(job_from_row).collect()
    }
}

fn slot_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<CalendarSlot> {
    Ok(CalendarSlot {
        id: parse_id(row.try_get::<String, _>("id")?)?,
        organization_id: parse_id(row.try_get::<String, _>("organization_id")?)?,
        tenant_id: parse_id(row.try_get::<String, _>("tenant_id")?)?,
        instance_id: parse_id(row.try_get::<String, _>("instance_id")?)?,
        recipient: row.try_get("recipient")?,
        title: row.try_get("title")?,
        body: row.try_get("body")?,
        status: CalendarSlotStatus::parse(&row.try_get::<String, _>("status")?)?,
        scheduled_at: parse_time(row.try_get::<String, _>("scheduled_at")?)?,
        created_at: parse_time(row.try_get::<String, _>("created_at")?)?,
        updated_at: parse_time(row.try_get::<String, _>("updated_at")?)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::AuthScope;

    async fn seeded() -> (Store, AuthScope, TenantId, InstanceId) {
        let store = Store::connect_memory().await.unwrap();
        let org = store.insert_organization("Org").await.unwrap();
        let tenant = store.insert_tenant(org.id, "Tenant").await.unwrap();
        let instance = store
            .insert_instance(org.id, tenant.id, "Line", "line-1")
            .await
            .unwrap();
        let scope = AuthScope::Tenant {
            organization_id: org.id,
            tenant_id: tenant.id,
        };
        (store, scope, tenant.id, instance.id)
    }

    #[test]
    fn calendar_legal_and_illegal_transitions() {
        assert!(CalendarSlotStatus::Idea.can_transition(CalendarSlotStatus::Drafted));
        assert!(CalendarSlotStatus::Drafted.can_transition(CalendarSlotStatus::Approved));
        assert!(CalendarSlotStatus::Drafted.can_transition(CalendarSlotStatus::Idea));
        assert!(CalendarSlotStatus::Approved.can_transition(CalendarSlotStatus::Queued));
        assert!(CalendarSlotStatus::Queued.can_transition(CalendarSlotStatus::Sent));
        assert!(CalendarSlotStatus::Queued.can_transition(CalendarSlotStatus::Failed));
        assert!(!CalendarSlotStatus::Idea.can_transition(CalendarSlotStatus::Approved));
        assert!(!CalendarSlotStatus::Drafted.can_transition(CalendarSlotStatus::Queued));
        assert!(!CalendarSlotStatus::Approved.can_transition(CalendarSlotStatus::Sent));
        assert!(!CalendarSlotStatus::Sent.can_transition(CalendarSlotStatus::Queued));
        assert!(!CalendarSlotStatus::Failed.can_transition(CalendarSlotStatus::Sent));
    }

    #[tokio::test]
    async fn unapproved_calendar_slot_is_not_claimable() {
        let (store, scope, tenant_id, instance_id) = seeded().await;
        let slots = store
            .plan_calendar_slots(
                scope,
                tenant_id,
                &[PlanSlotInput {
                    instance_id,
                    recipient: "111".into(),
                    title: "Launch note".into(),
                    scheduled_at: Utc::now(),
                }],
            )
            .await
            .unwrap();
        store
            .draft_calendar_item(scope, slots[0].id, "hello")
            .await
            .unwrap();
        assert!(store
            .list_claimable_jobs(10, Utc::now())
            .await
            .unwrap()
            .is_empty());
        store
            .approve_calendar_slot(scope, slots[0].id)
            .await
            .unwrap();
        assert_eq!(
            store
                .list_claimable_jobs(10, Utc::now())
                .await
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn atomic_calendar_transition_rejects_stale_status() {
        let (store, scope, tenant_id, instance_id) = seeded().await;
        let slots = store
            .plan_calendar_slots(
                scope,
                tenant_id,
                &[PlanSlotInput {
                    instance_id,
                    recipient: "111".into(),
                    title: "Launch note".into(),
                    scheduled_at: Utc::now(),
                }],
            )
            .await
            .unwrap();
        store
            .draft_calendar_item(scope, slots[0].id, "hello")
            .await
            .unwrap();
        let err = store
            .transition_calendar_slot(
                tenant_id,
                slots[0].id,
                CalendarSlotStatus::Idea,
                CalendarSlotStatus::Drafted,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, CoreError::Conflict(_)));
    }
}
