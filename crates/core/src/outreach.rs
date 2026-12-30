//! Outreach campaign state machine, job idempotency, and anti-ban rate limits.

use chrono::{DateTime, Datelike, Duration, Offset, Timelike, Utc};
use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::error::{CoreError, Result};
use crate::ids::{
    CampaignId, CampaignRecipientId, CampaignStepId, InstanceId, OrganizationId, OutboundJobId,
    StagedSendId, TenantId,
};
use crate::models::{AuthScope, StagedSend};
use crate::store::{is_unique_violation, parse_id, parse_time, Store};

/// `draft -> approved -> scheduled -> sending -> paused -> completed`, with
/// `paused -> sending` resume and `sending -> completed` when the queue drains.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CampaignStatus {
    Draft,
    Approved,
    Scheduled,
    Sending,
    Paused,
    Completed,
}

impl CampaignStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Approved => "approved",
            Self::Scheduled => "scheduled",
            Self::Sending => "sending",
            Self::Paused => "paused",
            Self::Completed => "completed",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "draft" => Ok(Self::Draft),
            "approved" => Ok(Self::Approved),
            "scheduled" => Ok(Self::Scheduled),
            "sending" => Ok(Self::Sending),
            "paused" => Ok(Self::Paused),
            "completed" => Ok(Self::Completed),
            other => Err(CoreError::Invalid(format!(
                "unknown campaign status {other}"
            ))),
        }
    }

    pub fn can_transition(self, to: Self) -> bool {
        matches!(
            (self, to),
            (Self::Draft, Self::Approved)
                | (Self::Approved, Self::Scheduled)
                | (Self::Scheduled, Self::Sending)
                | (Self::Sending, Self::Paused)
                | (Self::Paused, Self::Sending)
                | (Self::Sending, Self::Completed)
        )
    }

    pub fn worker_may_claim(self) -> bool {
        matches!(self, Self::Scheduled | Self::Sending)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Campaign {
    pub id: CampaignId,
    pub organization_id: OrganizationId,
    pub tenant_id: TenantId,
    pub instance_id: InstanceId,
    pub name: String,
    pub status: CampaignStatus,
    pub submitted_for_approval: bool,
    pub scheduled_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CampaignRecipient {
    pub id: CampaignRecipientId,
    pub campaign_id: CampaignId,
    pub tenant_id: TenantId,
    pub recipient: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CampaignStep {
    pub id: CampaignStepId,
    pub campaign_id: CampaignId,
    pub tenant_id: TenantId,
    pub step_index: i64,
    pub body: String,
    pub delay_secs: i64,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboundJobStatus {
    Pending,
    Claimed,
    Sending,
    Sent,
    Failed,
    Skipped,
}

impl OutboundJobStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Claimed => "claimed",
            Self::Sending => "sending",
            Self::Sent => "sent",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "pending" => Ok(Self::Pending),
            "claimed" => Ok(Self::Claimed),
            "sending" => Ok(Self::Sending),
            "sent" => Ok(Self::Sent),
            "failed" => Ok(Self::Failed),
            "skipped" => Ok(Self::Skipped),
            other => Err(CoreError::Invalid(format!("unknown job status {other}"))),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OutboundJob {
    pub id: OutboundJobId,
    pub organization_id: OrganizationId,
    pub tenant_id: TenantId,
    pub instance_id: InstanceId,
    pub campaign_id: Option<CampaignId>,
    pub calendar_slot_id: Option<crate::ids::CalendarSlotId>,
    pub staged_send_id: Option<StagedSendId>,
    pub step_id: String,
    pub recipient: String,
    pub body: String,
    pub idempotency_key: String,
    pub status: OutboundJobStatus,
    pub claimed_at: Option<DateTime<Utc>>,
    pub claimed_by: Option<String>,
    pub provider_message_id: Option<String>,
    pub last_error: Option<String>,
    pub attempt_count: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InstanceRateLimit {
    pub instance_id: InstanceId,
    pub organization_id: OrganizationId,
    pub tenant_id: TenantId,
    /// Most sends a day. `None` means the owner set no limit.
    pub daily_cap: Option<i64>,
    pub sent_on_date: Option<String>,
    pub sent_count: i64,
    /// First day of the warm-up. `None` means the owner did not ask for one.
    pub warmup_started_at: Option<DateTime<Utc>>,
    pub circuit_open: bool,
    pub circuit_reason: Option<String>,
    pub consecutive_errors: i64,
    pub unreplied_outbound: i64,
    pub paused: bool,
    pub pause_reason: Option<String>,
    pub min_recipient_cooldown_secs: i64,
    pub max_unreplied_outbound: i64,
    pub quiet_hours_start: Option<i64>,
    pub quiet_hours_end: Option<i64>,
    pub jitter_ms_min: i64,
    pub jitter_ms_max: i64,
    pub timezone: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RecipientSuppression {
    pub tenant_id: TenantId,
    pub recipient: String,
    pub opted_out: bool,
    pub reason: Option<String>,
    pub last_outbound_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct RateLimitDefaults {
    pub daily_cap: Option<i64>,
    pub min_recipient_cooldown_secs: i64,
    pub max_unreplied_outbound: i64,
    pub quiet_hours_start: Option<i64>,
    pub quiet_hours_end: Option<i64>,
    pub jitter_ms_min: i64,
    pub jitter_ms_max: i64,
}

impl Default for RateLimitDefaults {
    fn default() -> Self {
        Self {
            daily_cap: None,
            min_recipient_cooldown_secs: 86_400,
            max_unreplied_outbound: 50,
            quiet_hours_start: None,
            quiet_hours_end: None,
            jitter_ms_min: 250,
            jitter_ms_max: 1_500,
        }
    }
}

fn check_daily_cap(daily_cap: Option<i64>) -> Result<()> {
    if daily_cap.is_some_and(|cap| cap <= 0) {
        return Err(CoreError::Invalid(
            "daily_cap must be positive, or null for no limit".into(),
        ));
    }
    Ok(())
}

/// Deterministic idempotency key: `tenant_id + recipient + step_id`.
pub fn idempotency_key(tenant_id: TenantId, recipient: &str, step_id: &str) -> String {
    format!("{}:{}:{}", tenant_id, recipient.trim(), step_id)
}

/// Warm-up day number: the start date is day 1.
pub fn warmup_day(started_at: DateTime<Utc>, now: DateTime<Utc>) -> i64 {
    let days = (now.date_naive() - started_at.date_naive()).num_days();
    days.max(0) + 1
}

/// Most sends allowed today, or `None` for no limit. Both settings are the
/// owner's choice, and the lower one wins.
///
/// Warm-up, when it is on:
/// - days 1–3: 15/day
/// - days 4–7: 40/day
/// - days 8–14: 80/day
/// - day 15+: only `daily_cap`
pub fn warmup_daily_cap(
    started_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    daily_cap: Option<i64>,
) -> Option<i64> {
    let ramp = started_at.and_then(|start| match warmup_day(start, now) {
        1..=3 => Some(15),
        4..=7 => Some(40),
        8..=14 => Some(80),
        _ => None,
    });
    ramp.into_iter().chain(daily_cap).min()
}

pub fn in_quiet_hours(now: DateTime<Utc>, start: Option<i64>, end: Option<i64>) -> bool {
    in_quiet_hours_tz(now, start, end, "UTC")
}

pub fn in_quiet_hours_tz(
    now: DateTime<Utc>,
    start: Option<i64>,
    end: Option<i64>,
    timezone: &str,
) -> bool {
    let (Some(start), Some(end)) = (start, end) else {
        return false;
    };
    if !(0..=23).contains(&start) || !(0..=23).contains(&end) || start == end {
        return false;
    }
    let hour = local_hour(now, timezone);
    if start < end {
        hour >= start && hour < end
    } else {
        hour >= start || hour < end
    }
}

/// Quiet hours are both hours of a window, or neither.
pub fn check_quiet_hours(start: Option<i64>, end: Option<i64>) -> Result<()> {
    let valid = match (start, end) {
        (None, None) => true,
        (Some(start), Some(end)) => {
            (0..=23).contains(&start) && (0..=23).contains(&end) && start != end
        }
        _ => false,
    };
    if valid {
        return Ok(());
    }
    Err(CoreError::Invalid(
        "quiet hours need a start and an end, different hours from 0 to 23, or null for both to turn them off"
            .into(),
    ))
}

/// Resolve a timezone label to a UTC offset in minutes.
/// Accepts `UTC`, `UTC+1`, `UTC-05:30`, and IANA names such as `Africa/Lagos`.
pub fn timezone_offset_minutes(timezone: &str, now: DateTime<Utc>) -> i32 {
    let raw = timezone.trim();
    if raw.is_empty() || raw.eq_ignore_ascii_case("utc") || raw.eq_ignore_ascii_case("gmt") {
        return 0;
    }
    if let Some(offset) = parse_utc_offset(raw) {
        return offset;
    }
    named_timezone(raw).map_or(0, |zone| {
        now.with_timezone(&zone).offset().fix().local_minus_utc() / 60
    })
}

pub fn local_hour(now: DateTime<Utc>, timezone: &str) -> i64 {
    let shifted = now + Duration::minutes(i64::from(timezone_offset_minutes(timezone, now)));
    i64::from(shifted.hour())
}

fn parse_utc_offset(raw: &str) -> Option<i32> {
    let upper = raw.to_ascii_uppercase();
    let rest = upper
        .strip_prefix("UTC")
        .or_else(|| upper.strip_prefix("GMT"))?;
    if rest.is_empty() {
        return Some(0);
    }
    let (sign, body) = if let Some(body) = rest.strip_prefix('+') {
        (1, body)
    } else {
        let body = rest.strip_prefix('-')?;
        (-1, body)
    };
    parse_offset_body(body).map(|mins| mins * sign)
}

fn parse_offset_body(raw: &str) -> Option<i32> {
    if raw.is_empty() {
        return None;
    }
    if let Some((hours, minutes)) = raw.split_once(':') {
        let hours: i32 = hours.parse().ok()?;
        let minutes: i32 = minutes.parse().ok()?;
        if !(0..=14).contains(&hours) || !(0..60).contains(&minutes) {
            return None;
        }
        Some(hours * 60 + minutes)
    } else {
        let hours: i32 = raw.parse().ok()?;
        if !(0..=14).contains(&hours) {
            return None;
        }
        Some(hours * 60)
    }
}

/// Zone names come from the IANA database. The short names are kept because
/// earlier versions accepted them, each meaning a place and its summer time.
fn named_timezone(name: &str) -> Option<chrono_tz::Tz> {
    let name = match name {
        "WAT" => "Africa/Lagos",
        "EAT" => "Africa/Nairobi",
        "CAT" => "Africa/Harare",
        "CET" => "Europe/Paris",
        "EST" => "America/New_York",
        "PST" => "America/Los_Angeles",
        other => other,
    };
    name.parse().ok()
}

pub fn normalize_timezone(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok("UTC".into());
    }
    if trimmed.eq_ignore_ascii_case("utc") || trimmed.eq_ignore_ascii_case("gmt") {
        return Ok("UTC".into());
    }
    if parse_utc_offset(trimmed).is_some() {
        return Ok(trimmed.to_ascii_uppercase().replace("GMT", "UTC"));
    }
    if named_timezone(trimmed).is_some() {
        return Ok(trimmed.to_string());
    }
    Err(CoreError::Invalid(format!(
        "unsupported timezone {trimmed}; use UTC, UTC+1, or an IANA name such as Africa/Lagos"
    )))
}

/// `at` plus a delay, saturating instead of panicking on absurd values.
fn add_delay(at: DateTime<Utc>, delay_secs: i64) -> DateTime<Utc> {
    Duration::try_seconds(delay_secs)
        .and_then(|delay| at.checked_add_signed(delay))
        .unwrap_or(DateTime::<Utc>::MAX_UTC)
}

pub fn utc_date_key(now: DateTime<Utc>) -> String {
    format!("{:04}-{:02}-{:02}", now.year(), now.month(), now.day())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendBlock {
    Paused,
    CircuitOpen,
    OptedOut,
}

impl Store {
    pub async fn create_campaign(
        &self,
        scope: AuthScope,
        tenant_id: TenantId,
        instance_id: InstanceId,
        name: &str,
    ) -> Result<Campaign> {
        if name.trim().is_empty() {
            return Err(CoreError::Invalid("campaign name is required".into()));
        }
        if !scope.can_administer() {
            return Err(CoreError::Forbidden);
        }
        let tenant = self.get_tenant(scope, tenant_id).await?;
        let instance = self.get_instance(scope, instance_id).await?;
        if instance.tenant_id != tenant.id {
            return Err(CoreError::Forbidden);
        }
        let now = Utc::now();
        let campaign = Campaign {
            id: CampaignId::new(),
            organization_id: tenant.organization_id,
            tenant_id: tenant.id,
            instance_id: instance.id,
            name: name.trim().to_string(),
            status: CampaignStatus::Draft,
            submitted_for_approval: false,
            scheduled_at: None,
            created_at: now,
            updated_at: now,
        };
        sqlx::query(
            "INSERT INTO campaigns
             (id, organization_id, tenant_id, instance_id, name, status,
              submitted_for_approval, scheduled_at, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, 0, NULL, ?, ?)",
        )
        .bind(campaign.id.to_string())
        .bind(campaign.organization_id.to_string())
        .bind(campaign.tenant_id.to_string())
        .bind(campaign.instance_id.to_string())
        .bind(&campaign.name)
        .bind(campaign.status.as_str())
        .bind(campaign.created_at.to_rfc3339())
        .bind(campaign.updated_at.to_rfc3339())
        .execute(self.pool())
        .await?;
        self.ensure_instance_rate_limit(&instance, &RateLimitDefaults::default())
            .await?;
        Ok(campaign)
    }

    pub async fn get_campaign(
        &self,
        scope: AuthScope,
        campaign_id: CampaignId,
    ) -> Result<Campaign> {
        let row = sqlx::query(
            "SELECT id, organization_id, tenant_id, instance_id, name, status,
                    submitted_for_approval, scheduled_at, created_at, updated_at
             FROM campaigns WHERE id = ?",
        )
        .bind(campaign_id.to_string())
        .fetch_optional(self.reader())
        .await?
        .ok_or(CoreError::NotFound)?;
        let campaign = campaign_from_row(&row)?;
        if !scope.allows_instance(
            campaign.organization_id,
            campaign.tenant_id,
            campaign.instance_id,
        ) {
            return Err(CoreError::Forbidden);
        }
        Ok(campaign)
    }

    pub async fn list_campaigns(
        &self,
        scope: AuthScope,
        tenant_id: Option<TenantId>,
    ) -> Result<Vec<Campaign>> {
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
                    "SELECT id, organization_id, tenant_id, instance_id, name, status,
                            submitted_for_approval, scheduled_at, created_at, updated_at
                     FROM campaigns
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
                    "SELECT id, organization_id, tenant_id, instance_id, name, status,
                            submitted_for_approval, scheduled_at, created_at, updated_at
                     FROM campaigns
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
                    "SELECT id, organization_id, tenant_id, instance_id, name, status,
                            submitted_for_approval, scheduled_at, created_at, updated_at
                     FROM campaigns WHERE organization_id = ? ORDER BY created_at",
                )
                .bind(organization_id.to_string())
                .fetch_all(self.reader())
                .await?
            }
        };
        let mut campaigns: Vec<Campaign> =
            rows.iter().map(campaign_from_row).collect::<Result<_>>()?;
        if let Some(instance_id) = scope.instance_id() {
            campaigns.retain(|campaign| campaign.instance_id == instance_id);
        }
        Ok(campaigns)
    }

    pub async fn add_recipients(
        &self,
        scope: AuthScope,
        campaign_id: CampaignId,
        recipients: &[String],
    ) -> Result<Vec<CampaignRecipient>> {
        let campaign = self.get_campaign(scope, campaign_id).await?;
        if campaign.status != CampaignStatus::Draft {
            return Err(CoreError::Conflict(
                "recipients can only be added while the campaign is draft".into(),
            ));
        }
        if recipients.is_empty() {
            return Err(CoreError::Invalid(
                "at least one recipient is required".into(),
            ));
        }
        let mut inserted = Vec::new();
        let mut tx = self.pool().begin().await?;
        for raw in recipients {
            let recipient = raw.trim();
            if recipient.is_empty() {
                return Err(CoreError::Invalid("recipient must not be empty".into()));
            }
            let row = CampaignRecipient {
                id: CampaignRecipientId::new(),
                campaign_id: campaign.id,
                tenant_id: campaign.tenant_id,
                recipient: recipient.to_string(),
                created_at: Utc::now(),
            };
            match sqlx::query(
                "INSERT INTO campaign_recipients
                 (id, campaign_id, tenant_id, recipient, created_at)
                 VALUES (?, ?, ?, ?, ?)",
            )
            .bind(row.id.to_string())
            .bind(row.campaign_id.to_string())
            .bind(row.tenant_id.to_string())
            .bind(&row.recipient)
            .bind(row.created_at.to_rfc3339())
            .execute(&mut *tx)
            .await
            {
                Ok(_) => inserted.push(row),
                Err(err) if is_unique_violation(&err) => {}
                Err(err) => return Err(err.into()),
            }
        }
        tx.commit().await?;
        Ok(inserted)
    }

    pub async fn draft_sequence(
        &self,
        scope: AuthScope,
        campaign_id: CampaignId,
        steps: &[(String, i64)],
    ) -> Result<Vec<CampaignStep>> {
        let campaign = self.get_campaign(scope, campaign_id).await?;
        if campaign.status != CampaignStatus::Draft {
            return Err(CoreError::Conflict(
                "sequence can only be drafted while the campaign is draft".into(),
            ));
        }
        if steps.is_empty() {
            return Err(CoreError::Invalid("at least one step is required".into()));
        }
        let mut tx = self.pool().begin().await?;
        sqlx::query("DELETE FROM campaign_steps WHERE campaign_id = ? AND tenant_id = ?")
            .bind(campaign.id.to_string())
            .bind(campaign.tenant_id.to_string())
            .execute(&mut *tx)
            .await?;
        let mut drafted = Vec::new();
        for (index, (body, delay_secs)) in steps.iter().enumerate() {
            if body.trim().is_empty() {
                return Err(CoreError::Invalid("step body is required".into()));
            }
            if *delay_secs < 0 {
                return Err(CoreError::Invalid("delay_secs must be >= 0".into()));
            }
            let step = CampaignStep {
                id: CampaignStepId::new(),
                campaign_id: campaign.id,
                tenant_id: campaign.tenant_id,
                step_index: index as i64,
                body: body.trim().to_string(),
                delay_secs: *delay_secs,
                created_at: Utc::now(),
            };
            sqlx::query(
                "INSERT INTO campaign_steps
                 (id, campaign_id, tenant_id, step_index, body, delay_secs, created_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(step.id.to_string())
            .bind(step.campaign_id.to_string())
            .bind(step.tenant_id.to_string())
            .bind(step.step_index)
            .bind(&step.body)
            .bind(step.delay_secs)
            .bind(step.created_at.to_rfc3339())
            .execute(&mut *tx)
            .await?;
            drafted.push(step);
        }
        tx.commit().await?;
        Ok(drafted)
    }

    pub async fn list_campaign_recipients(
        &self,
        scope: AuthScope,
        campaign_id: CampaignId,
    ) -> Result<Vec<CampaignRecipient>> {
        let campaign = self.get_campaign(scope, campaign_id).await?;
        let rows = sqlx::query(
            "SELECT id, campaign_id, tenant_id, recipient, created_at
             FROM campaign_recipients WHERE campaign_id = ? AND tenant_id = ?
             ORDER BY created_at",
        )
        .bind(campaign.id.to_string())
        .bind(campaign.tenant_id.to_string())
        .fetch_all(self.reader())
        .await?;
        rows.iter().map(recipient_from_row).collect()
    }

    pub async fn list_campaign_steps(
        &self,
        scope: AuthScope,
        campaign_id: CampaignId,
    ) -> Result<Vec<CampaignStep>> {
        let campaign = self.get_campaign(scope, campaign_id).await?;
        let rows = sqlx::query(
            "SELECT id, campaign_id, tenant_id, step_index, body, delay_secs, created_at
             FROM campaign_steps WHERE campaign_id = ? AND tenant_id = ?
             ORDER BY step_index",
        )
        .bind(campaign.id.to_string())
        .bind(campaign.tenant_id.to_string())
        .fetch_all(self.reader())
        .await?;
        rows.iter().map(step_from_row).collect()
    }

    pub async fn submit_campaign_for_approval(
        &self,
        scope: AuthScope,
        campaign_id: CampaignId,
    ) -> Result<Campaign> {
        let campaign = self.get_campaign(scope, campaign_id).await?;
        if campaign.status != CampaignStatus::Draft {
            return Err(CoreError::Conflict(
                "only draft campaigns can be submitted for approval".into(),
            ));
        }
        let recipients = self.list_campaign_recipients(scope, campaign_id).await?;
        let steps = self.list_campaign_steps(scope, campaign_id).await?;
        if recipients.is_empty() || steps.is_empty() {
            return Err(CoreError::Invalid(
                "campaign needs recipients and a drafted sequence before approval".into(),
            ));
        }
        let now = Utc::now();
        let result = sqlx::query(
            "UPDATE campaigns
             SET submitted_for_approval = 1, updated_at = ?
             WHERE id = ? AND tenant_id = ? AND status = 'draft'",
        )
        .bind(now.to_rfc3339())
        .bind(campaign.id.to_string())
        .bind(campaign.tenant_id.to_string())
        .execute(self.pool())
        .await?;
        if result.rows_affected() == 0 {
            return Err(CoreError::Conflict("campaign is no longer in draft".into()));
        }
        self.get_campaign(scope, campaign_id).await
    }

    pub async fn reject_campaign_submission(
        &self,
        scope: AuthScope,
        campaign_id: CampaignId,
    ) -> Result<Campaign> {
        let campaign = self.get_campaign(scope, campaign_id).await?;
        if campaign.status != CampaignStatus::Draft || !campaign.submitted_for_approval {
            return Err(CoreError::Conflict(
                "only submitted draft campaigns can be rejected".into(),
            ));
        }
        let result = sqlx::query(
            "UPDATE campaigns
             SET submitted_for_approval = 0, updated_at = ?
             WHERE id = ? AND tenant_id = ? AND status = 'draft' AND submitted_for_approval = 1",
        )
        .bind(Utc::now().to_rfc3339())
        .bind(campaign.id.to_string())
        .bind(campaign.tenant_id.to_string())
        .execute(self.pool())
        .await?;
        if result.rows_affected() == 0 {
            return Err(CoreError::Conflict(
                "campaign submission changed concurrently".into(),
            ));
        }
        self.get_campaign(scope, campaign_id).await
    }

    pub async fn request_campaign_edit(
        &self,
        scope: AuthScope,
        campaign_id: CampaignId,
        note: &str,
    ) -> Result<Campaign> {
        if !scope.can_administer() {
            return Err(CoreError::Forbidden);
        }
        let campaign = self.get_campaign(scope, campaign_id).await?;
        if campaign.status != CampaignStatus::Draft || !campaign.submitted_for_approval {
            return Err(CoreError::Conflict(
                "only submitted draft campaigns can be returned for edit".into(),
            ));
        }
        let note = note.trim();
        if note.is_empty() {
            return Err(CoreError::Invalid("edit note is required".into()));
        }
        sqlx::query(
            "UPDATE campaigns
             SET submitted_for_approval = 0, edit_note = ?, updated_at = ?
             WHERE id = ? AND tenant_id = ? AND status = 'draft'",
        )
        .bind(note)
        .bind(Utc::now().to_rfc3339())
        .bind(campaign.id.to_string())
        .bind(campaign.tenant_id.to_string())
        .execute(self.pool())
        .await?;
        self.get_campaign(scope, campaign_id).await
    }

    pub async fn approve_campaign(
        &self,
        scope: AuthScope,
        campaign_id: CampaignId,
    ) -> Result<Campaign> {
        let campaign = self.get_campaign(scope, campaign_id).await?;
        if !campaign.submitted_for_approval {
            return Err(CoreError::Conflict(
                "campaign must be submitted for approval first".into(),
            ));
        }
        self.transition_campaign(
            campaign.tenant_id,
            campaign.id,
            CampaignStatus::Draft,
            CampaignStatus::Approved,
        )
        .await?;
        self.get_campaign(scope, campaign_id).await
    }

    pub async fn schedule_campaign(
        &self,
        scope: AuthScope,
        campaign_id: CampaignId,
        scheduled_at: Option<DateTime<Utc>>,
    ) -> Result<Campaign> {
        let campaign = self.get_campaign(scope, campaign_id).await?;
        self.transition_campaign(
            campaign.tenant_id,
            campaign.id,
            CampaignStatus::Approved,
            CampaignStatus::Scheduled,
        )
        .await?;
        let when = scheduled_at.unwrap_or_else(Utc::now);
        sqlx::query(
            "UPDATE campaigns SET scheduled_at = ?, updated_at = ?
             WHERE id = ? AND tenant_id = ? AND status = 'scheduled'",
        )
        .bind(when.to_rfc3339())
        .bind(Utc::now().to_rfc3339())
        .bind(campaign.id.to_string())
        .bind(campaign.tenant_id.to_string())
        .execute(self.pool())
        .await?;
        self.enqueue_campaign_jobs(&campaign, when).await?;
        self.get_campaign(scope, campaign_id).await
    }

    pub async fn pause_campaign(
        &self,
        scope: AuthScope,
        campaign_id: CampaignId,
    ) -> Result<Campaign> {
        let campaign = self.get_campaign(scope, campaign_id).await?;
        self.transition_campaign(
            campaign.tenant_id,
            campaign.id,
            CampaignStatus::Sending,
            CampaignStatus::Paused,
        )
        .await?;
        self.get_campaign(scope, campaign_id).await
    }

    pub async fn resume_campaign(
        &self,
        scope: AuthScope,
        campaign_id: CampaignId,
    ) -> Result<Campaign> {
        let campaign = self.get_campaign(scope, campaign_id).await?;
        self.transition_campaign(
            campaign.tenant_id,
            campaign.id,
            CampaignStatus::Paused,
            CampaignStatus::Sending,
        )
        .await?;
        self.get_campaign(scope, campaign_id).await
    }

    /// Atomic compare-and-swap on campaign status. A concurrent writer that
    /// already moved the row causes this update to affect zero rows.
    pub async fn transition_campaign(
        &self,
        tenant_id: TenantId,
        campaign_id: CampaignId,
        from: CampaignStatus,
        to: CampaignStatus,
    ) -> Result<()> {
        if !from.can_transition(to) {
            return Err(CoreError::Conflict(format!(
                "illegal campaign transition {} -> {}",
                from.as_str(),
                to.as_str()
            )));
        }
        let result = sqlx::query(
            "UPDATE campaigns
             SET status = ?, updated_at = ?
             WHERE id = ? AND tenant_id = ? AND status = ?",
        )
        .bind(to.as_str())
        .bind(Utc::now().to_rfc3339())
        .bind(campaign_id.to_string())
        .bind(tenant_id.to_string())
        .bind(from.as_str())
        .execute(self.pool())
        .await?;
        if result.rows_affected() == 0 {
            return Err(CoreError::Conflict(format!(
                "campaign transition {} -> {} rejected",
                from.as_str(),
                to.as_str()
            )));
        }
        Ok(())
    }

    async fn enqueue_campaign_jobs(
        &self,
        campaign: &Campaign,
        starts_at: DateTime<Utc>,
    ) -> Result<()> {
        let recipients = sqlx::query(
            "SELECT recipient FROM campaign_recipients
             WHERE campaign_id = ? AND tenant_id = ?",
        )
        .bind(campaign.id.to_string())
        .bind(campaign.tenant_id.to_string())
        .fetch_all(self.reader())
        .await?;
        let steps = sqlx::query(
            "SELECT id, body, step_index, delay_secs FROM campaign_steps
             WHERE campaign_id = ? AND tenant_id = ? ORDER BY step_index",
        )
        .bind(campaign.id.to_string())
        .bind(campaign.tenant_id.to_string())
        .fetch_all(self.reader())
        .await?;
        let now = Utc::now().to_rfc3339();
        let mut tx = self.pool().begin().await?;
        for recipient_row in recipients {
            let recipient: String = recipient_row.try_get("recipient")?;
            let mut due = starts_at;
            for step_row in &steps {
                let step_id: String = step_row.try_get("id")?;
                let body: String = step_row.try_get("body")?;
                let step_index: i64 = step_row.try_get("step_index")?;
                let delay_secs: i64 = step_row.try_get("delay_secs")?;
                due = add_delay(due, delay_secs);
                let key = idempotency_key(campaign.tenant_id, &recipient, &step_id);
                let job_id = OutboundJobId::new();
                match sqlx::query(
                    "INSERT INTO outbound_jobs
                     (id, organization_id, tenant_id, instance_id, campaign_id, calendar_slot_id,
                      step_id, recipient, body, idempotency_key, status, attempt_count,
                      not_before, step_index, delay_secs, created_at, updated_at)
                     VALUES (?, ?, ?, ?, ?, NULL, ?, ?, ?, ?, 'pending', 0, ?, ?, ?, ?, ?)",
                )
                .bind(job_id.to_string())
                .bind(campaign.organization_id.to_string())
                .bind(campaign.tenant_id.to_string())
                .bind(campaign.instance_id.to_string())
                .bind(campaign.id.to_string())
                .bind(&step_id)
                .bind(&recipient)
                .bind(&body)
                .bind(&key)
                .bind(due.to_rfc3339())
                .bind(step_index)
                .bind(delay_secs)
                .bind(&now)
                .bind(&now)
                .execute(&mut *tx)
                .await
                {
                    Ok(_) => {}
                    Err(err) if is_unique_violation(&err) => {}
                    Err(err) => return Err(err.into()),
                }
            }
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn get_job(&self, job_id: OutboundJobId) -> Result<OutboundJob> {
        let row = sqlx::query(JOB_SELECT)
            .bind(job_id.to_string())
            .fetch_optional(self.reader())
            .await?
            .ok_or(CoreError::NotFound)?;
        job_from_row(&row)
    }

    pub async fn list_jobs_for_campaign(
        &self,
        tenant_id: TenantId,
        campaign_id: CampaignId,
    ) -> Result<Vec<OutboundJob>> {
        let rows = sqlx::query(
            "SELECT id, organization_id, tenant_id, instance_id, campaign_id, calendar_slot_id,
                    staged_send_id, step_id, recipient, body, idempotency_key, status, claimed_at, claimed_by,
                    provider_message_id, last_error, attempt_count, created_at, updated_at
             FROM outbound_jobs WHERE tenant_id = ? AND campaign_id = ?
             ORDER BY created_at",
        )
        .bind(tenant_id.to_string())
        .bind(campaign_id.to_string())
        .fetch_all(self.reader())
        .await?;
        rows.iter().map(job_from_row).collect()
    }

    /// Pending jobs whose parent is approved and whose time has come, at most
    /// `per_instance` for each number so one busy number cannot hide another.
    /// Recipients in cooldown sort last so they cannot hide ready ones.
    /// Replies go before campaigns: someone is waiting for them.
    pub async fn list_claimable_jobs(
        &self,
        per_instance: i64,
        now: DateTime<Utc>,
    ) -> Result<Vec<OutboundJob>> {
        let now = now.to_rfc3339();
        let rows = sqlx::query(
            "WITH ready AS (
                SELECT j.*, ROW_NUMBER() OVER (
                    PARTITION BY j.instance_id
                    ORDER BY
                        CASE WHEN g.automation_rule_id IS NULL AND g.id IS NOT NULL AND EXISTS (
                                SELECT 1 FROM inbound_messages m
                                WHERE m.instance_id = j.instance_id
                                  AND m.chat_id IN (j.recipient, j.recipient || '@s.whatsapp.net')
                                  AND m.from_me = 0
                                  AND m.created_at > p.last_outbound_at)
                             THEN 0
                             WHEN p.last_outbound_at IS NOT NULL
                              AND unixepoch(p.last_outbound_at)
                                  + COALESCE(r.min_recipient_cooldown_secs, 0) > unixepoch(?1)
                             THEN 1 ELSE 0 END,
                        j.staged_send_id IS NULL,
                        j.created_at, j.step_index, j.id
                ) AS place
                FROM outbound_jobs j
                LEFT JOIN campaigns c ON c.id = j.campaign_id
                LEFT JOIN content_calendar_slots s ON s.id = j.calendar_slot_id
                LEFT JOIN staged_sends g ON g.id = j.staged_send_id
                LEFT JOIN instance_rate_limits r ON r.instance_id = j.instance_id
                LEFT JOIN recipient_suppressions p
                    ON p.tenant_id = j.tenant_id AND p.recipient = j.recipient
                WHERE j.status = 'pending'
                  AND (j.not_before IS NULL OR j.not_before <= ?1)
                  AND (
                        (j.campaign_id IS NOT NULL AND c.status IN ('scheduled', 'sending'))
                        OR (j.calendar_slot_id IS NOT NULL
                            AND s.status IN ('approved', 'queued')
                            AND s.scheduled_at <= ?1)
                        OR g.status = 'approved'
                  )
                  AND (r.instance_id IS NULL OR (r.paused = 0 AND r.circuit_open = 0))
                  AND NOT EXISTS (
                        SELECT 1 FROM outbound_jobs e
                        WHERE e.campaign_id = j.campaign_id
                          AND e.recipient = j.recipient
                          AND e.step_index < j.step_index
                          AND e.status IN ('pending', 'claimed', 'sending')
                  )
             )
             SELECT id, organization_id, tenant_id, instance_id, campaign_id, calendar_slot_id,
                    staged_send_id, step_id, recipient, body, idempotency_key, status, claimed_at, claimed_by,
                    provider_message_id, last_error, attempt_count, created_at, updated_at
             FROM ready WHERE place <= ?2
             ORDER BY place, created_at",
        )
        .bind(now)
        .bind(per_instance)
        .fetch_all(self.reader())
        .await?;
        rows.iter().map(job_from_row).collect()
    }

    /// Claim a pending job only when its parent is still sendable.
    pub async fn claim_job(
        &self,
        job_id: OutboundJobId,
        tenant_id: TenantId,
        worker_id: &str,
    ) -> Result<bool> {
        let now = Utc::now().to_rfc3339();
        let result = sqlx::query(
            "UPDATE outbound_jobs
             SET status = 'claimed', claimed_at = ?, claimed_by = ?,
                 attempt_count = attempt_count + 1, updated_at = ?
             WHERE id = ? AND tenant_id = ? AND status = 'pending'
               AND (
                    (campaign_id IS NOT NULL AND EXISTS (
                        SELECT 1 FROM campaigns c
                        WHERE c.id = outbound_jobs.campaign_id
                          AND c.tenant_id = outbound_jobs.tenant_id
                          AND c.status IN ('scheduled', 'sending')
                    ))
                    OR (calendar_slot_id IS NOT NULL AND EXISTS (
                        SELECT 1 FROM content_calendar_slots s
                        WHERE s.id = outbound_jobs.calendar_slot_id
                          AND s.tenant_id = outbound_jobs.tenant_id
                          AND s.status IN ('approved', 'queued')
                    ))
                    OR EXISTS (
                        SELECT 1 FROM staged_sends g
                        WHERE g.id = outbound_jobs.staged_send_id AND g.status = 'approved'
                    )
               )
               AND NOT EXISTS (
                    SELECT 1 FROM instance_rate_limits r
                    WHERE r.instance_id = outbound_jobs.instance_id
                      AND (r.paused = 1 OR r.circuit_open = 1)
               )",
        )
        .bind(&now)
        .bind(worker_id)
        .bind(&now)
        .bind(job_id.to_string())
        .bind(tenant_id.to_string())
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Last gate before the engine call. Pause, breaker, parent state and
    /// opt-out are re-read in the same statement that commits to sending, so
    /// anything that changed during the typing delay stops the message.
    pub async fn mark_job_sending(
        &self,
        job_id: OutboundJobId,
        tenant_id: TenantId,
        worker_id: &str,
    ) -> Result<bool> {
        let result = sqlx::query(
            "UPDATE outbound_jobs
             SET status = 'sending', updated_at = ?
             WHERE id = ? AND tenant_id = ? AND status = 'claimed' AND claimed_by = ?
               AND NOT EXISTS (
                    SELECT 1 FROM instance_rate_limits r
                    WHERE r.instance_id = outbound_jobs.instance_id
                      AND (r.paused = 1 OR r.circuit_open = 1)
               )
               AND NOT EXISTS (
                    SELECT 1 FROM recipient_suppressions p
                    WHERE p.tenant_id = outbound_jobs.tenant_id
                      AND p.recipient = outbound_jobs.recipient
                      AND p.opted_out = 1
               )
               AND (
                    EXISTS (
                        SELECT 1 FROM campaigns c
                        WHERE c.id = outbound_jobs.campaign_id
                          AND c.status IN ('scheduled', 'sending')
                    )
                    OR EXISTS (
                        SELECT 1 FROM content_calendar_slots s
                        WHERE s.id = outbound_jobs.calendar_slot_id
                          AND s.status IN ('approved', 'queued')
                    )
                    OR EXISTS (
                        SELECT 1 FROM staged_sends g
                        WHERE g.id = outbound_jobs.staged_send_id AND g.status = 'approved'
                    )
               )",
        )
        .bind(Utc::now().to_rfc3339())
        .bind(job_id.to_string())
        .bind(tenant_id.to_string())
        .bind(worker_id)
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() == 1)
    }

    pub async fn mark_job_sent(
        &self,
        job_id: OutboundJobId,
        tenant_id: TenantId,
        provider_message_id: &str,
    ) -> Result<bool> {
        let result = sqlx::query(
            "UPDATE outbound_jobs
             SET status = 'sent', provider_message_id = ?, last_error = NULL, updated_at = ?
             WHERE id = ? AND tenant_id = ? AND status IN ('claimed', 'sending')",
        )
        .bind(provider_message_id)
        .bind(Utc::now().to_rfc3339())
        .bind(job_id.to_string())
        .bind(tenant_id.to_string())
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() == 1)
    }

    pub async fn mark_job_failed(
        &self,
        job_id: OutboundJobId,
        tenant_id: TenantId,
        error: &str,
        retry: bool,
    ) -> Result<()> {
        let status = if retry { "pending" } else { "failed" };
        sqlx::query(
            "UPDATE outbound_jobs
             SET status = ?, last_error = ?, claimed_at = NULL, claimed_by = NULL, updated_at = ?
             WHERE id = ? AND tenant_id = ? AND status IN ('claimed', 'sending')",
        )
        .bind(status)
        .bind(error)
        .bind(Utc::now().to_rfc3339())
        .bind(job_id.to_string())
        .bind(tenant_id.to_string())
        .execute(self.pool())
        .await?;
        Ok(())
    }

    pub async fn mark_job_skipped(
        &self,
        job_id: OutboundJobId,
        tenant_id: TenantId,
        reason: &str,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE outbound_jobs
             SET status = 'skipped', last_error = ?, updated_at = ?
             WHERE id = ? AND tenant_id = ? AND status IN ('pending', 'claimed')",
        )
        .bind(reason)
        .bind(Utc::now().to_rfc3339())
        .bind(job_id.to_string())
        .bind(tenant_id.to_string())
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// Put a claimed job back. Only the worker holding the claim can do it.
    /// Returns whether the claim was still held.
    pub async fn release_claim(
        &self,
        job_id: OutboundJobId,
        tenant_id: TenantId,
        worker_id: &str,
    ) -> Result<bool> {
        let result = sqlx::query(
            "UPDATE outbound_jobs
             SET status = 'pending', claimed_at = NULL, claimed_by = NULL, updated_at = ?
             WHERE id = ? AND tenant_id = ? AND status = 'claimed' AND claimed_by = ?",
        )
        .bind(Utc::now().to_rfc3339())
        .bind(job_id.to_string())
        .bind(tenant_id.to_string())
        .bind(worker_id)
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Give back one unit of today's cap for a message that never left.
    pub async fn refund_daily_send(
        &self,
        instance_id: InstanceId,
        now: DateTime<Utc>,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE instance_rate_limits SET sent_count = sent_count - 1, updated_at = ?
             WHERE instance_id = ? AND sent_on_date = ? AND sent_count > 0",
        )
        .bind(now.to_rfc3339())
        .bind(instance_id.to_string())
        .bind(utc_date_key(now))
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// The next step's delay counts from when this one was really sent.
    pub async fn schedule_next_step(
        &self,
        job: &OutboundJob,
        sent_at: DateTime<Utc>,
    ) -> Result<()> {
        let Some(campaign_id) = job.campaign_id else {
            return Ok(());
        };
        let next = sqlx::query(
            "SELECT id, delay_secs, not_before FROM outbound_jobs
             WHERE campaign_id = ?1 AND recipient = ?2 AND status = 'pending'
               AND step_index > (SELECT step_index FROM outbound_jobs WHERE id = ?3)
             ORDER BY step_index LIMIT 1",
        )
        .bind(campaign_id.to_string())
        .bind(&job.recipient)
        .bind(job.id.to_string())
        .fetch_optional(self.pool())
        .await?;
        let Some(row) = next else {
            return Ok(());
        };
        let mut due = add_delay(sent_at, row.try_get("delay_secs")?);
        if let Some(planned) = row.try_get::<Option<String>, _>("not_before")? {
            due = due.max(parse_time(planned)?);
        }
        sqlx::query(
            "UPDATE outbound_jobs SET not_before = ?, updated_at = ?
             WHERE id = ? AND status = 'pending'",
        )
        .bind(due.to_rfc3339())
        .bind(Utc::now().to_rfc3339())
        .bind(row.try_get::<String, _>("id")?)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// Jobs left in `sending` after a crash are not resent: at-most-once.
    pub async fn fail_inflight_sending_jobs(&self) -> Result<u64> {
        let result = sqlx::query(
            "UPDATE outbound_jobs
             SET status = 'failed', last_error = 'worker restarted during send', updated_at = ?
             WHERE status = 'sending'",
        )
        .bind(Utc::now().to_rfc3339())
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected())
    }

    pub async fn reclaim_stale_claims(&self, older_than: DateTime<Utc>) -> Result<u64> {
        let result = sqlx::query(
            "UPDATE outbound_jobs
             SET status = 'pending', claimed_at = NULL, claimed_by = NULL, updated_at = ?
             WHERE status = 'claimed' AND claimed_at IS NOT NULL AND claimed_at < ?",
        )
        .bind(Utc::now().to_rfc3339())
        .bind(older_than.to_rfc3339())
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected())
    }

    pub async fn campaign_jobs_drained(
        &self,
        tenant_id: TenantId,
        campaign_id: CampaignId,
    ) -> Result<bool> {
        let remaining: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM outbound_jobs
             WHERE tenant_id = ? AND campaign_id = ?
               AND status IN ('pending', 'claimed', 'sending')",
        )
        .bind(tenant_id.to_string())
        .bind(campaign_id.to_string())
        .fetch_one(self.reader())
        .await?;
        Ok(remaining == 0)
    }

    pub async fn ensure_instance_rate_limit(
        &self,
        instance: &crate::models::WhatsAppInstance,
        defaults: &RateLimitDefaults,
    ) -> Result<InstanceRateLimit> {
        if let Ok(existing) = self.get_instance_rate_limit(instance.id).await {
            return Ok(existing);
        }
        let now = Utc::now();
        sqlx::query(
            "INSERT OR IGNORE INTO instance_rate_limits
             (instance_id, organization_id, tenant_id, daily_cap, sent_on_date, sent_count,
              circuit_open, consecutive_errors, unreplied_outbound, paused,
              min_recipient_cooldown_secs, max_unreplied_outbound, quiet_hours_start,
              quiet_hours_end, jitter_ms_min, jitter_ms_max, updated_at)
             VALUES (?, ?, ?, ?, NULL, 0, 0, 0, 0, 0, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(instance.id.to_string())
        .bind(instance.organization_id.to_string())
        .bind(instance.tenant_id.to_string())
        .bind(defaults.daily_cap)
        .bind(defaults.min_recipient_cooldown_secs)
        .bind(defaults.max_unreplied_outbound)
        .bind(defaults.quiet_hours_start)
        .bind(defaults.quiet_hours_end)
        .bind(defaults.jitter_ms_min)
        .bind(defaults.jitter_ms_max)
        .bind(now.to_rfc3339())
        .execute(self.pool())
        .await?;
        self.get_instance_rate_limit(instance.id).await
    }

    pub async fn get_instance_rate_limit(
        &self,
        instance_id: InstanceId,
    ) -> Result<InstanceRateLimit> {
        let row = sqlx::query(
            "SELECT instance_id, organization_id, tenant_id, daily_cap, sent_on_date, sent_count,
                    warmup_started_at, circuit_open, circuit_reason, consecutive_errors,
                    unreplied_outbound, paused, pause_reason, min_recipient_cooldown_secs,
                    max_unreplied_outbound, quiet_hours_start, quiet_hours_end, jitter_ms_min,
                    jitter_ms_max, timezone, updated_at
             FROM instance_rate_limits WHERE instance_id = ?",
        )
        .bind(instance_id.to_string())
        .fetch_optional(self.reader())
        .await?
        .ok_or(CoreError::NotFound)?;
        rate_limit_from_row(&row)
    }

    /// Why nothing may be sent to this contact from this number right now.
    /// One narrow read, because every direct send waits for it.
    pub async fn send_block(
        &self,
        instance: &crate::models::WhatsAppInstance,
        to: &str,
    ) -> Result<Option<SendBlock>> {
        // No row in either table means no limit was set and nobody opted out.
        let (paused, circuit_open, opted_out): (bool, bool, bool) = sqlx::query_as(
            "SELECT
               EXISTS (SELECT 1 FROM instance_rate_limits WHERE instance_id = ?1 AND paused = 1),
               EXISTS (SELECT 1 FROM instance_rate_limits
                       WHERE instance_id = ?1 AND circuit_open = 1),
               EXISTS (SELECT 1 FROM recipient_suppressions
                       WHERE tenant_id = ?2 AND recipient = ?3 AND opted_out = 1)",
        )
        .bind(instance.id.to_string())
        .bind(instance.tenant_id.to_string())
        .bind(recipient_key(to))
        .fetch_one(self.reader())
        .await?;
        Ok(if paused {
            Some(SendBlock::Paused)
        } else if circuit_open {
            Some(SendBlock::CircuitOpen)
        } else if opted_out {
            Some(SendBlock::OptedOut)
        } else {
            None
        })
    }

    /// Replaces every setting. `None` for the warm-up turns it off.
    pub async fn configure_instance_rate_limit(
        &self,
        instance_id: InstanceId,
        defaults: &RateLimitDefaults,
        warmup_started_at: Option<DateTime<Utc>>,
    ) -> Result<InstanceRateLimit> {
        check_daily_cap(defaults.daily_cap)?;
        sqlx::query(
            "UPDATE instance_rate_limits
             SET daily_cap = ?, min_recipient_cooldown_secs = ?, max_unreplied_outbound = ?,
                 quiet_hours_start = ?, quiet_hours_end = ?, jitter_ms_min = ?, jitter_ms_max = ?,
                 warmup_started_at = ?, updated_at = ?
             WHERE instance_id = ?",
        )
        .bind(defaults.daily_cap)
        .bind(defaults.min_recipient_cooldown_secs)
        .bind(defaults.max_unreplied_outbound)
        .bind(defaults.quiet_hours_start)
        .bind(defaults.quiet_hours_end)
        .bind(defaults.jitter_ms_min)
        .bind(defaults.jitter_ms_max)
        .bind(warmup_started_at.map(|at| at.to_rfc3339()))
        .bind(Utc::now().to_rfc3339())
        .bind(instance_id.to_string())
        .execute(self.pool())
        .await?;
        self.get_instance_rate_limit(instance_id).await
    }

    pub fn effective_daily_cap(limit: &InstanceRateLimit, now: DateTime<Utc>) -> Option<i64> {
        warmup_daily_cap(limit.warmup_started_at, now, limit.daily_cap)
    }

    /// Atomically consume one send from today's cap. Returns false when the
    /// instance is already at its warm-up-adjusted daily cap.
    pub async fn try_consume_daily_send(
        &self,
        instance_id: InstanceId,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        self.enqueue_count_send(instance_id, now).await
    }

    pub async fn record_send_success(&self, instance_id: InstanceId) -> Result<InstanceRateLimit> {
        sqlx::query(
            "UPDATE instance_rate_limits
             SET consecutive_errors = 0,
                 unreplied_outbound = unreplied_outbound + 1,
                 updated_at = ?
             WHERE instance_id = ?",
        )
        .bind(Utc::now().to_rfc3339())
        .bind(instance_id.to_string())
        .execute(self.pool())
        .await?;
        self.get_instance_rate_limit(instance_id).await
    }

    pub async fn record_send_error(
        &self,
        instance_id: InstanceId,
        spike_threshold: i64,
        reason: &str,
    ) -> Result<InstanceRateLimit> {
        sqlx::query(
            "UPDATE instance_rate_limits
             SET consecutive_errors = consecutive_errors + 1, updated_at = ?
             WHERE instance_id = ?",
        )
        .bind(Utc::now().to_rfc3339())
        .bind(instance_id.to_string())
        .execute(self.pool())
        .await?;
        let limit = self.get_instance_rate_limit(instance_id).await?;
        if limit.consecutive_errors >= spike_threshold {
            self.trip_instance_circuit(instance_id, reason).await?;
        }
        self.get_instance_rate_limit(instance_id).await
    }

    /// Pause sending for a single instance. Other instances are untouched.
    pub async fn trip_instance_circuit(
        &self,
        instance_id: InstanceId,
        reason: &str,
    ) -> Result<InstanceRateLimit> {
        sqlx::query(
            "UPDATE instance_rate_limits
             SET circuit_open = 1, paused = 1, circuit_reason = ?, pause_reason = ?, updated_at = ?
             WHERE instance_id = ?",
        )
        .bind(reason)
        .bind(reason)
        .bind(Utc::now().to_rfc3339())
        .bind(instance_id.to_string())
        .execute(self.pool())
        .await?;
        sqlx::query(
            "UPDATE campaigns
             SET status = 'paused', updated_at = ?
             WHERE instance_id = ? AND status = 'sending'",
        )
        .bind(Utc::now().to_rfc3339())
        .bind(instance_id.to_string())
        .execute(self.pool())
        .await?;
        self.invalidate_instance(instance_id);
        self.get_instance_rate_limit(instance_id).await
    }

    pub async fn pause_instance_sending(
        &self,
        instance_id: InstanceId,
        reason: &str,
    ) -> Result<InstanceRateLimit> {
        sqlx::query(
            "UPDATE instance_rate_limits
             SET paused = 1, pause_reason = ?, updated_at = ?
             WHERE instance_id = ?",
        )
        .bind(reason)
        .bind(Utc::now().to_rfc3339())
        .bind(instance_id.to_string())
        .execute(self.pool())
        .await?;
        sqlx::query(
            "UPDATE campaigns
             SET status = 'paused', updated_at = ?
             WHERE instance_id = ? AND status = 'sending'",
        )
        .bind(Utc::now().to_rfc3339())
        .bind(instance_id.to_string())
        .execute(self.pool())
        .await?;
        self.invalidate_instance(instance_id);
        self.get_instance_rate_limit(instance_id).await
    }

    pub async fn resume_instance_sending(
        &self,
        instance_id: InstanceId,
    ) -> Result<InstanceRateLimit> {
        let current = self.get_instance_rate_limit(instance_id).await?;
        if current.circuit_open {
            return Err(CoreError::Conflict(
                "circuit breaker is open; reset the breaker before resuming".into(),
            ));
        }
        sqlx::query(
            "UPDATE instance_rate_limits
             SET paused = 0, pause_reason = NULL, updated_at = ?
             WHERE instance_id = ?",
        )
        .bind(Utc::now().to_rfc3339())
        .bind(instance_id.to_string())
        .execute(self.pool())
        .await?;
        self.invalidate_instance(instance_id);
        self.get_instance_rate_limit(instance_id).await
    }

    pub async fn reset_instance_breaker(
        &self,
        instance_id: InstanceId,
    ) -> Result<InstanceRateLimit> {
        sqlx::query(
            "UPDATE instance_rate_limits
             SET circuit_open = 0, circuit_reason = NULL, consecutive_errors = 0,
                 paused = 0, pause_reason = NULL, updated_at = ?
             WHERE instance_id = ?",
        )
        .bind(Utc::now().to_rfc3339())
        .bind(instance_id.to_string())
        .execute(self.pool())
        .await?;
        self.invalidate_instance(instance_id);
        self.get_instance_rate_limit(instance_id).await
    }

    /// Changes the settings that are given. `Some(None)` removes one.
    pub async fn patch_instance_rate_limits(
        &self,
        instance_id: InstanceId,
        daily_cap: Option<Option<i64>>,
        warmup_started_at: Option<Option<DateTime<Utc>>>,
        quiet_hours_start: Option<Option<i64>>,
        quiet_hours_end: Option<Option<i64>>,
        timezone: Option<&str>,
    ) -> Result<InstanceRateLimit> {
        let current = self.get_instance_rate_limit(instance_id).await?;
        let daily_cap = daily_cap.unwrap_or(current.daily_cap);
        check_daily_cap(daily_cap)?;
        let warmup = warmup_started_at.unwrap_or(current.warmup_started_at);
        let quiet_changed = quiet_hours_start.is_some() || quiet_hours_end.is_some();
        let quiet_start = quiet_hours_start.unwrap_or(current.quiet_hours_start);
        let quiet_end = quiet_hours_end.unwrap_or(current.quiet_hours_end);
        if quiet_changed {
            check_quiet_hours(quiet_start, quiet_end)?;
        }
        let timezone = match timezone {
            Some(raw) => normalize_timezone(raw)?,
            None => current.timezone.clone(),
        };
        sqlx::query(
            "UPDATE instance_rate_limits
             SET daily_cap = ?, warmup_started_at = ?, quiet_hours_start = ?, quiet_hours_end = ?,
                 timezone = ?, updated_at = ?
             WHERE instance_id = ?",
        )
        .bind(daily_cap)
        .bind(warmup.map(|at| at.to_rfc3339()))
        .bind(quiet_start)
        .bind(quiet_end)
        .bind(&timezone)
        .bind(Utc::now().to_rfc3339())
        .bind(instance_id.to_string())
        .execute(self.pool())
        .await?;
        self.invalidate_instance(instance_id);
        self.get_instance_rate_limit(instance_id).await
    }

    pub async fn heartbeat_hours(
        &self,
        instance_id: InstanceId,
        now: DateTime<Utc>,
    ) -> Result<Vec<i64>> {
        let since = now - Duration::hours(24);
        let sends = self.list_recent_sends(instance_id, since).await?;
        let mut buckets = vec![0i64; 24];
        for send in sends {
            let hours_ago = (now - send.sent_at).num_hours().clamp(0, 23) as usize;
            buckets[23 - hours_ago] += 1;
        }
        Ok(buckets)
    }

    pub async fn record_inbound_reply(&self, instance_id: InstanceId) -> Result<InstanceRateLimit> {
        sqlx::query(
            "UPDATE instance_rate_limits
             SET unreplied_outbound = 0, updated_at = ?
             WHERE instance_id = ?",
        )
        .bind(Utc::now().to_rfc3339())
        .bind(instance_id.to_string())
        .execute(self.pool())
        .await?;
        self.get_instance_rate_limit(instance_id).await
    }

    pub async fn suppress_recipient(
        &self,
        scope: AuthScope,
        tenant_id: TenantId,
        recipient: &str,
        reason: &str,
    ) -> Result<RecipientSuppression> {
        self.get_tenant(scope, tenant_id).await?;
        let recipient = &recipient_key(recipient);
        if recipient.is_empty() {
            return Err(CoreError::Invalid("recipient is required".into()));
        }
        let now = Utc::now();
        sqlx::query(
            "INSERT INTO recipient_suppressions
             (tenant_id, recipient, opted_out, reason, last_outbound_at, created_at, updated_at)
             VALUES (?, ?, 1, ?, NULL, ?, ?)
             ON CONFLICT (tenant_id, recipient) DO UPDATE SET
                opted_out = 1, reason = excluded.reason, updated_at = excluded.updated_at",
        )
        .bind(tenant_id.to_string())
        .bind(recipient)
        .bind(reason)
        .bind(now.to_rfc3339())
        .bind(now.to_rfc3339())
        .execute(self.pool())
        .await?;
        self.get_recipient_suppression(tenant_id, recipient)
            .await?
            .ok_or(CoreError::NotFound)
    }

    pub async fn get_recipient_suppression(
        &self,
        tenant_id: TenantId,
        recipient: &str,
    ) -> Result<Option<RecipientSuppression>> {
        let row = sqlx::query(
            "SELECT tenant_id, recipient, opted_out, reason, last_outbound_at, created_at, updated_at
             FROM recipient_suppressions WHERE tenant_id = ? AND recipient = ?",
        )
        .bind(tenant_id.to_string())
        .bind(recipient_key(recipient))
        .fetch_optional(self.reader())
        .await?;
        row.as_ref().map(suppression_from_row).transpose()
    }

    pub async fn recipient_is_opted_out(
        &self,
        tenant_id: TenantId,
        recipient: &str,
    ) -> Result<bool> {
        Ok(self
            .get_recipient_suppression(tenant_id, recipient)
            .await?
            .is_some_and(|row| row.opted_out))
    }

    pub async fn recipient_in_cooldown(
        &self,
        tenant_id: TenantId,
        recipient: &str,
        cooldown_secs: i64,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        if cooldown_secs <= 0 {
            return Ok(false);
        }
        let Some(row) = self.get_recipient_suppression(tenant_id, recipient).await? else {
            return Ok(false);
        };
        let Some(last) = row.last_outbound_at else {
            return Ok(false);
        };
        Ok(now < last + Duration::seconds(cooldown_secs))
    }

    /// Whether this person has written since we last sent them anything. An
    /// approved reply to them is a conversation, which the cooldown is not for.
    /// A rule's reply always waits it out.
    pub async fn is_waiting_for_reply(&self, job: &OutboundJob) -> Result<bool> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS (
                SELECT 1 FROM staged_sends WHERE id = ?4 AND automation_rule_id IS NULL
             ) AND EXISTS (
                SELECT 1 FROM inbound_messages m
                WHERE m.instance_id = ?1 AND m.chat_id IN (?2, ?2 || '@s.whatsapp.net')
                  AND m.from_me = 0
                  AND m.created_at > COALESCE((
                        SELECT last_outbound_at FROM recipient_suppressions
                        WHERE tenant_id = ?3 AND recipient = ?2), '')
             )",
        )
        .bind(job.instance_id.to_string())
        .bind(&job.recipient)
        .bind(job.tenant_id.to_string())
        .bind(job.staged_send_id.map(|id| id.to_string()))
        .fetch_one(self.reader())
        .await?)
    }

    pub async fn record_recipient_outbound(
        &self,
        tenant_id: TenantId,
        recipient: &str,
        now: DateTime<Utc>,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO recipient_suppressions
             (tenant_id, recipient, opted_out, reason, last_outbound_at, created_at, updated_at)
             VALUES (?, ?, 0, NULL, ?, ?, ?)
             ON CONFLICT (tenant_id, recipient) DO UPDATE SET
                last_outbound_at = excluded.last_outbound_at,
                updated_at = excluded.updated_at",
        )
        .bind(tenant_id.to_string())
        .bind(recipient_key(recipient))
        .bind(now.to_rfc3339())
        .bind(now.to_rfc3339())
        .bind(now.to_rfc3339())
        .execute(self.pool())
        .await?;
        Ok(())
    }
}

/// One spelling per phone number, so that an opt-out holds however the number is
/// written. Groups and hidden ids keep theirs. Migration 12 does the same.
pub(crate) fn recipient_key(raw: &str) -> String {
    let raw = raw.trim();
    let number = raw
        .strip_suffix("@s.whatsapp.net")
        .or_else(|| raw.strip_suffix("@c.us"))
        .unwrap_or(raw);
    if number.contains('@') {
        return number.to_string();
    }
    number.replace(['+', ' ', '-', '(', ')', '.'], "")
}

pub(crate) async fn queue_staged_send(
    conn: &mut sqlx::SqliteConnection,
    staged: &StagedSend,
) -> Result<()> {
    let recipient = recipient_key(&staged.to_jid);
    let step_id = staged.id.to_string();
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO outbound_jobs
         (id, organization_id, tenant_id, instance_id, staged_send_id, step_id, recipient,
          body, idempotency_key, status, attempt_count, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 'pending', 0, ?, ?)",
    )
    .bind(OutboundJobId::new().to_string())
    .bind(staged.organization_id.to_string())
    .bind(staged.tenant_id.to_string())
    .bind(staged.instance_id.to_string())
    .bind(&step_id)
    .bind(&step_id)
    .bind(&recipient)
    .bind(&staged.body)
    .bind(idempotency_key(staged.tenant_id, &recipient, &step_id))
    .bind(&now)
    .bind(&now)
    .execute(conn)
    .await?;
    Ok(())
}

const JOB_SELECT: &str =
    "SELECT id, organization_id, tenant_id, instance_id, campaign_id, calendar_slot_id,
            staged_send_id, step_id, recipient, body, idempotency_key, status, claimed_at, claimed_by,
            provider_message_id, last_error, attempt_count, created_at, updated_at
     FROM outbound_jobs WHERE id = ?";

fn campaign_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<Campaign> {
    let scheduled_raw: Option<String> = row.try_get("scheduled_at")?;
    let submitted: i64 = row.try_get("submitted_for_approval")?;
    Ok(Campaign {
        id: parse_id(row.try_get::<String, _>("id")?)?,
        organization_id: parse_id(row.try_get::<String, _>("organization_id")?)?,
        tenant_id: parse_id(row.try_get::<String, _>("tenant_id")?)?,
        instance_id: parse_id(row.try_get::<String, _>("instance_id")?)?,
        name: row.try_get("name")?,
        status: CampaignStatus::parse(&row.try_get::<String, _>("status")?)?,
        submitted_for_approval: submitted != 0,
        scheduled_at: scheduled_raw.map(parse_time).transpose()?,
        created_at: parse_time(row.try_get::<String, _>("created_at")?)?,
        updated_at: parse_time(row.try_get::<String, _>("updated_at")?)?,
    })
}

fn recipient_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<CampaignRecipient> {
    Ok(CampaignRecipient {
        id: parse_id(row.try_get::<String, _>("id")?)?,
        campaign_id: parse_id(row.try_get::<String, _>("campaign_id")?)?,
        tenant_id: parse_id(row.try_get::<String, _>("tenant_id")?)?,
        recipient: row.try_get("recipient")?,
        created_at: parse_time(row.try_get::<String, _>("created_at")?)?,
    })
}

fn step_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<CampaignStep> {
    Ok(CampaignStep {
        id: parse_id(row.try_get::<String, _>("id")?)?,
        campaign_id: parse_id(row.try_get::<String, _>("campaign_id")?)?,
        tenant_id: parse_id(row.try_get::<String, _>("tenant_id")?)?,
        step_index: row.try_get("step_index")?,
        body: row.try_get("body")?,
        delay_secs: row.try_get("delay_secs")?,
        created_at: parse_time(row.try_get::<String, _>("created_at")?)?,
    })
}

pub(crate) fn job_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<OutboundJob> {
    let campaign_raw: Option<String> = row.try_get("campaign_id")?;
    let slot_raw: Option<String> = row.try_get("calendar_slot_id")?;
    let staged_raw: Option<String> = row.try_get("staged_send_id")?;
    let claimed_raw: Option<String> = row.try_get("claimed_at")?;
    Ok(OutboundJob {
        id: parse_id(row.try_get::<String, _>("id")?)?,
        organization_id: parse_id(row.try_get::<String, _>("organization_id")?)?,
        tenant_id: parse_id(row.try_get::<String, _>("tenant_id")?)?,
        instance_id: parse_id(row.try_get::<String, _>("instance_id")?)?,
        campaign_id: campaign_raw.map(parse_id).transpose()?,
        calendar_slot_id: slot_raw.map(parse_id).transpose()?,
        staged_send_id: staged_raw.map(parse_id).transpose()?,
        step_id: row.try_get("step_id")?,
        recipient: row.try_get("recipient")?,
        body: row.try_get("body")?,
        idempotency_key: row.try_get("idempotency_key")?,
        status: OutboundJobStatus::parse(&row.try_get::<String, _>("status")?)?,
        claimed_at: claimed_raw.map(parse_time).transpose()?,
        claimed_by: row.try_get("claimed_by")?,
        provider_message_id: row.try_get("provider_message_id")?,
        last_error: row.try_get("last_error")?,
        attempt_count: row.try_get("attempt_count")?,
        created_at: parse_time(row.try_get::<String, _>("created_at")?)?,
        updated_at: parse_time(row.try_get::<String, _>("updated_at")?)?,
    })
}

fn rate_limit_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<InstanceRateLimit> {
    let circuit_open: i64 = row.try_get("circuit_open")?;
    let paused: i64 = row.try_get("paused")?;
    Ok(InstanceRateLimit {
        instance_id: parse_id(row.try_get::<String, _>("instance_id")?)?,
        organization_id: parse_id(row.try_get::<String, _>("organization_id")?)?,
        tenant_id: parse_id(row.try_get::<String, _>("tenant_id")?)?,
        daily_cap: row.try_get("daily_cap")?,
        sent_on_date: row.try_get("sent_on_date")?,
        sent_count: row.try_get("sent_count")?,
        warmup_started_at: row
            .try_get::<Option<String>, _>("warmup_started_at")?
            .map(parse_time)
            .transpose()?,
        circuit_open: circuit_open != 0,
        circuit_reason: row.try_get("circuit_reason")?,
        consecutive_errors: row.try_get("consecutive_errors")?,
        unreplied_outbound: row.try_get("unreplied_outbound")?,
        paused: paused != 0,
        pause_reason: row.try_get("pause_reason")?,
        min_recipient_cooldown_secs: row.try_get("min_recipient_cooldown_secs")?,
        max_unreplied_outbound: row.try_get("max_unreplied_outbound")?,
        quiet_hours_start: row.try_get("quiet_hours_start")?,
        quiet_hours_end: row.try_get("quiet_hours_end")?,
        jitter_ms_min: row.try_get("jitter_ms_min")?,
        jitter_ms_max: row.try_get("jitter_ms_max")?,
        timezone: row
            .try_get::<String, _>("timezone")
            .unwrap_or_else(|_| "UTC".into()),
        updated_at: parse_time(row.try_get::<String, _>("updated_at")?)?,
    })
}

fn suppression_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<RecipientSuppression> {
    let opted_out: i64 = row.try_get("opted_out")?;
    let last_raw: Option<String> = row.try_get("last_outbound_at")?;
    Ok(RecipientSuppression {
        tenant_id: parse_id(row.try_get::<String, _>("tenant_id")?)?,
        recipient: row.try_get("recipient")?,
        opted_out: opted_out != 0,
        reason: row.try_get("reason")?,
        last_outbound_at: last_raw.map(parse_time).transpose()?,
        created_at: parse_time(row.try_get::<String, _>("created_at")?)?,
        updated_at: parse_time(row.try_get::<String, _>("updated_at")?)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::AuthScope;
    use chrono::TimeZone;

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
    fn campaign_legal_and_illegal_transitions() {
        assert!(CampaignStatus::Draft.can_transition(CampaignStatus::Approved));
        assert!(CampaignStatus::Approved.can_transition(CampaignStatus::Scheduled));
        assert!(CampaignStatus::Scheduled.can_transition(CampaignStatus::Sending));
        assert!(CampaignStatus::Sending.can_transition(CampaignStatus::Paused));
        assert!(CampaignStatus::Paused.can_transition(CampaignStatus::Sending));
        assert!(CampaignStatus::Sending.can_transition(CampaignStatus::Completed));
        assert!(!CampaignStatus::Draft.can_transition(CampaignStatus::Sending));
        assert!(!CampaignStatus::Draft.can_transition(CampaignStatus::Scheduled));
        assert!(!CampaignStatus::Approved.can_transition(CampaignStatus::Sending));
        assert!(!CampaignStatus::Paused.can_transition(CampaignStatus::Completed));
        assert!(!CampaignStatus::Completed.can_transition(CampaignStatus::Sending));
        assert!(!CampaignStatus::Sending.can_transition(CampaignStatus::Draft));
    }

    #[test]
    fn warmup_ramp_caps_increase_with_instance_age() {
        let start = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let cap = |days, limit| warmup_daily_cap(Some(start), start + Duration::days(days), limit);
        assert_eq!(cap(0, Some(200)), Some(15));
        assert_eq!(cap(2, Some(200)), Some(15));
        assert_eq!(cap(3, Some(200)), Some(40));
        assert_eq!(cap(7, Some(200)), Some(80));
        assert_eq!(cap(14, Some(200)), Some(200));
        assert_eq!(cap(0, Some(10)), Some(10));
        // Either setting works without the other, and neither means no limit.
        assert_eq!(cap(0, None), Some(15));
        assert_eq!(cap(14, None), None);
        assert_eq!(warmup_daily_cap(None, start, Some(30)), Some(30));
        assert_eq!(warmup_daily_cap(None, start, None), None);
    }

    #[test]
    fn quiet_hours_wrap_midnight() {
        let noon = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
        let night = Utc.with_ymd_and_hms(2026, 1, 1, 23, 0, 0).unwrap();
        assert!(!in_quiet_hours(noon, Some(22), Some(7)));
        assert!(in_quiet_hours(night, Some(22), Some(7)));
        assert!(!in_quiet_hours(noon, None, None));
    }

    #[test]
    fn named_zones_follow_the_real_clock_changes() {
        let offset = |zone: &str, month, day, hour, minute| {
            let at = Utc
                .with_ymd_and_hms(2026, month, day, hour, minute, 0)
                .unwrap();
            timezone_offset_minutes(zone, at)
        };
        // The minute before each change, and the change itself.
        assert_eq!(offset("America/New_York", 3, 8, 6, 59), -300);
        assert_eq!(offset("America/New_York", 3, 8, 7, 0), -240);
        assert_eq!(offset("America/New_York", 11, 1, 5, 59), -240);
        assert_eq!(offset("America/New_York", 11, 1, 6, 0), -300);
        assert_eq!(offset("Europe/London", 3, 29, 0, 59), 0);
        assert_eq!(offset("Europe/London", 3, 29, 1, 0), 60);
        assert_eq!(offset("Europe/London", 10, 25, 0, 59), 60);
        assert_eq!(offset("Europe/London", 10, 25, 1, 0), 0);
        // South of the equator, and a zone that is not a whole hour.
        assert_eq!(offset("Australia/Sydney", 1, 1, 0, 0), 660);
        assert_eq!(offset("Asia/Kathmandu", 1, 1, 0, 0), 345);
    }

    #[test]
    fn timezones_saved_before_still_mean_the_same_place() {
        let january = Utc.with_ymd_and_hms(2026, 1, 15, 12, 0, 0).unwrap();
        let july = Utc.with_ymd_and_hms(2026, 7, 15, 12, 0, 0).unwrap();
        for (label, winter, summer) in [
            ("UTC", 0, 0),
            ("UTC+1", 60, 60),
            ("UTC-05:30", -330, -330),
            ("WAT", 60, 60),
            ("EAT", 180, 180),
            ("CAT", 120, 120),
            ("CET", 60, 120),
            ("EST", -300, -240),
            ("PST", -480, -420),
            ("Africa/Lagos", 60, 60),
            ("Asia/Calcutta", 330, 330),
        ] {
            assert_eq!(normalize_timezone(label).unwrap(), label);
            assert_eq!(timezone_offset_minutes(label, january), winter, "{label}");
            assert_eq!(timezone_offset_minutes(label, july), summer, "{label}");
        }
        assert!(normalize_timezone("Mars/Olympus").is_err());
    }

    #[tokio::test]
    async fn atomic_campaign_transition_rejects_stale_status() {
        let (store, scope, tenant_id, instance_id) = seeded().await;
        let campaign = store
            .create_campaign(scope, tenant_id, instance_id, "Launch")
            .await
            .unwrap();
        store
            .add_recipients(scope, campaign.id, &["111".into()])
            .await
            .unwrap();
        store
            .draft_sequence(scope, campaign.id, &[("hello".into(), 0)])
            .await
            .unwrap();
        store
            .submit_campaign_for_approval(scope, campaign.id)
            .await
            .unwrap();
        store.approve_campaign(scope, campaign.id).await.unwrap();
        let err = store
            .transition_campaign(
                tenant_id,
                campaign.id,
                CampaignStatus::Draft,
                CampaignStatus::Approved,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, CoreError::Conflict(_)));
        let loaded = store.get_campaign(scope, campaign.id).await.unwrap();
        assert_eq!(loaded.status, CampaignStatus::Approved);
    }

    #[tokio::test]
    async fn unapproved_campaign_jobs_are_not_claimable() {
        let (store, scope, tenant_id, instance_id) = seeded().await;
        let campaign = store
            .create_campaign(scope, tenant_id, instance_id, "Launch")
            .await
            .unwrap();
        store
            .add_recipients(scope, campaign.id, &["111".into()])
            .await
            .unwrap();
        store
            .draft_sequence(scope, campaign.id, &[("hello".into(), 0)])
            .await
            .unwrap();
        store
            .submit_campaign_for_approval(scope, campaign.id)
            .await
            .unwrap();
        store.approve_campaign(scope, campaign.id).await.unwrap();
        // Approved but not scheduled: no jobs, and worker query stays empty.
        let jobs = store.list_claimable_jobs(10, Utc::now()).await.unwrap();
        assert!(jobs.is_empty());
        store
            .schedule_campaign(scope, campaign.id, None)
            .await
            .unwrap();
        let jobs = store.list_claimable_jobs(10, Utc::now()).await.unwrap();
        assert_eq!(jobs.len(), 1);
    }
}
