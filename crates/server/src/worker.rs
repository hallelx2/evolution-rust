//! Paced outbound worker with idempotent claims and per-instance anti-ban guards.

use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use chrono::{Duration as ChronoDuration, Utc};
use evolution_core::{
    evaluate_pre_send, next_burst_rest, render_spintax, BurstRestConfig, CalendarSlotStatus,
    CampaignStatus, EngineError, InstanceId, OutboundJob, PaceDecision, PatternMatchConfig,
    PatternVerdict, RateLimitDefaults, RecentSend, SendTextRequest,
};
use parking_lot::Mutex;
use rand::Rng;
use tracing::{info, warn};

use crate::AppState;

#[derive(Debug, Clone)]
pub struct WorkerConfig {
    pub worker_id: String,
    pub poll_interval: Duration,
    /// Jobs taken per number in one pass.
    pub batch_size: i64,
    /// Upper bound on any single engine call.
    pub engine_timeout: Duration,
    pub error_spike_threshold: i64,
    pub apply_jitter: bool,
    pub enforce_pattern_matchers: bool,
    pub now: Option<chrono::DateTime<Utc>>,
}

impl Default for WorkerConfig {
    fn default() -> Self {
        Self {
            worker_id: format!("worker-{}", uuid::Uuid::new_v4()),
            poll_interval: Duration::from_millis(500),
            batch_size: 25,
            engine_timeout: Duration::from_secs(30),
            error_spike_threshold: 3,
            apply_jitter: true,
            enforce_pattern_matchers: true,
            now: None,
        }
    }
}

impl WorkerConfig {
    pub fn for_tests() -> Self {
        Self {
            worker_id: "test-worker".into(),
            poll_interval: Duration::from_millis(10),
            batch_size: 50,
            engine_timeout: Duration::from_secs(30),
            error_spike_threshold: 3,
            apply_jitter: false,
            enforce_pattern_matchers: false,
            now: None,
        }
    }

    pub fn from_env() -> Self {
        let mut config = Self::default();
        if let Ok(value) = std::env::var("WORKER_ERROR_SPIKE_THRESHOLD") {
            if let Ok(parsed) = value.parse() {
                config.error_spike_threshold = parsed;
            }
        }
        config
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WorkerTick {
    pub claimed: usize,
    pub sent: usize,
    pub skipped: usize,
    pub deferred: usize,
    pub failed: usize,
}

/// Each number sends in its own lane, so one that is slow, resting or hung
/// never holds up the others.
pub fn spawn_worker(state: AppState, config: WorkerConfig) {
    tokio::spawn(async move {
        if let Err(err) = state.store.fail_inflight_sending_jobs().await {
            warn!("failed to quarantine in-flight jobs after restart: {err}");
        }
        let busy: Arc<Mutex<HashSet<InstanceId>>> = Arc::default();
        loop {
            match due_lanes(&state, &config).await {
                Ok(lanes) => {
                    for (instance_id, jobs) in lanes {
                        if !busy.lock().insert(instance_id) {
                            continue;
                        }
                        let state = state.clone();
                        let config = config.clone();
                        let guard = LaneGuard {
                            busy: Arc::clone(&busy),
                            instance_id,
                        };
                        tokio::spawn(async move {
                            let _guard = guard;
                            run_lane(&state, &config, jobs).await;
                        });
                    }
                }
                Err(err) => warn!("outbound worker tick failed: {err}"),
            }
            tokio::time::sleep(config.poll_interval).await;
        }
    });
}

struct LaneGuard {
    busy: Arc<Mutex<HashSet<InstanceId>>>,
    instance_id: InstanceId,
}

impl Drop for LaneGuard {
    fn drop(&mut self) {
        self.busy.lock().remove(&self.instance_id);
    }
}

type Lanes = Vec<(InstanceId, Vec<OutboundJob>)>;

async fn due_lanes(state: &AppState, config: &WorkerConfig) -> evolution_core::Result<Lanes> {
    let now = config.now.unwrap_or_else(Utc::now);
    state
        .store
        .reclaim_stale_claims(now - ChronoDuration::seconds(30))
        .await?;
    let mut lanes: Lanes = Vec::new();
    for job in state
        .store
        .list_claimable_jobs(config.batch_size, now)
        .await?
    {
        match lanes.iter_mut().find(|(id, _)| *id == job.instance_id) {
            Some((_, jobs)) => jobs.push(job),
            None => lanes.push((job.instance_id, vec![job])),
        }
    }
    Ok(lanes)
}

/// One pass over everything due, waiting for every lane to finish.
pub async fn process_due_jobs(
    state: &AppState,
    config: &WorkerConfig,
) -> evolution_core::Result<WorkerTick> {
    let mut running = tokio::task::JoinSet::new();
    for (_, jobs) in due_lanes(state, config).await? {
        let state = state.clone();
        let config = config.clone();
        running.spawn(async move { run_lane(&state, &config, jobs).await });
    }
    let mut total = WorkerTick::default();
    while let Some(lane) = running.join_next().await {
        match lane {
            Ok(tick) => total.add(&tick),
            Err(err) => warn!("outbound lane stopped: {err}"),
        }
    }
    Ok(total)
}

async fn run_lane(state: &AppState, config: &WorkerConfig, jobs: Vec<OutboundJob>) -> WorkerTick {
    let mut tick = WorkerTick::default();
    let mut remaining = jobs.len();
    for job in jobs {
        let now = config.now.unwrap_or_else(Utc::now);
        match process_one_job(state, config, &job, now).await {
            Ok(JobOutcome::Sent) => {
                tick.claimed += 1;
                tick.sent += 1;
            }
            Ok(JobOutcome::Skipped) => tick.skipped += 1,
            Ok(JobOutcome::Deferred) => tick.deferred += 1,
            Ok(JobOutcome::NumberBlocked) => {
                tick.deferred += remaining;
                break;
            }
            Ok(JobOutcome::Failed) => {
                tick.claimed += 1;
                tick.failed += 1;
            }
            Ok(JobOutcome::LostClaim) => {}
            Err(err) => {
                warn!(job_id = %job.id, "job processing error: {err}");
                tick.failed += 1;
            }
        }
        remaining -= 1;
    }
    tick
}

impl WorkerTick {
    fn add(&mut self, other: &Self) {
        self.claimed += other.claimed;
        self.sent += other.sent;
        self.skipped += other.skipped;
        self.deferred += other.deferred;
        self.failed += other.failed;
    }
}

enum JobOutcome {
    Sent,
    Skipped,
    /// This job cannot go now; others on the same number may.
    Deferred,
    /// Nothing on this number can go now.
    NumberBlocked,
    Failed,
    LostClaim,
}

async fn within<T>(
    limit: Duration,
    call: impl Future<Output = Result<T, EngineError>>,
) -> Result<T, EngineError> {
    tokio::time::timeout(limit, call).await.unwrap_or_else(|_| {
        Err(EngineError::Unconfirmed(format!(
            "no answer within {} ms",
            limit.as_millis()
        )))
    })
}

/// Return an unsent job to the queue and give its cap back.
async fn put_back(
    state: &AppState,
    config: &WorkerConfig,
    job: &OutboundJob,
    now: chrono::DateTime<Utc>,
) -> evolution_core::Result<bool> {
    let held = state
        .store
        .release_claim(job.id, job.tenant_id, &config.worker_id)
        .await?;
    if held {
        state.store.refund_daily_send(job.instance_id, now).await?;
    }
    Ok(held)
}

async fn process_one_job(
    state: &AppState,
    config: &WorkerConfig,
    job: &OutboundJob,
    now: chrono::DateTime<Utc>,
) -> evolution_core::Result<JobOutcome> {
    let instance = &match load_instance(state, job).await {
        Ok(instance) => instance,
        Err(_) => return Ok(JobOutcome::Deferred),
    };
    let limit = state
        .store
        .ensure_instance_rate_limit(instance, &RateLimitDefaults::default())
        .await?;

    if limit.paused || limit.circuit_open {
        return Ok(JobOutcome::NumberBlocked);
    }
    if evolution_core::in_quiet_hours_tz(
        now,
        limit.quiet_hours_start,
        limit.quiet_hours_end,
        &limit.timezone,
    ) {
        return Ok(JobOutcome::NumberBlocked);
    }
    if state
        .store
        .recipient_is_opted_out(job.tenant_id, &job.recipient)
        .await?
    {
        state
            .store
            .mark_job_skipped(job.id, job.tenant_id, "recipient opted out")
            .await?;
        complete_campaign_if_drained(state, job).await?;
        return Ok(JobOutcome::Skipped);
    }
    if state
        .store
        .recipient_in_cooldown(
            job.tenant_id,
            &job.recipient,
            limit.min_recipient_cooldown_secs,
            now,
        )
        .await?
        && !(job.staged_send_id.is_some() && state.store.is_waiting_for_reply(job).await?)
    {
        return Ok(JobOutcome::Deferred);
    }
    if limit.unreplied_outbound >= limit.max_unreplied_outbound {
        pause_for_one_way(state, job, &limit).await?;
        return Ok(JobOutcome::NumberBlocked);
    }

    // A reply is sent exactly as it was approved.
    let rendered_body = match job.staged_send_id {
        Some(_) => job.body.clone(),
        None => render_spintax(&job.body, &job.idempotency_key),
    };
    if config.enforce_pattern_matchers
        && pattern_blocks_send(state, job, &rendered_body, now).await?
    {
        return Ok(JobOutcome::NumberBlocked);
    }
    if config.apply_jitter || config.enforce_pattern_matchers {
        let pacing = state.store.load_pacing_state(job.instance_id).await?;
        if pacing.rest_until.is_some_and(|until| now < until) {
            return Ok(JobOutcome::NumberBlocked);
        }
    }
    if let Some(slot_id) = job.calendar_slot_id {
        if let Ok(slot) = state
            .store
            .get_calendar_slot(
                evolution_core::AuthScope::Tenant {
                    organization_id: job.organization_id,
                    tenant_id: job.tenant_id,
                },
                slot_id,
            )
            .await
        {
            if slot.scheduled_at > now {
                return Ok(JobOutcome::Deferred);
            }
        }
    }

    let status = match within(
        config.engine_timeout,
        state.engine.instance_status(&instance.engine_name),
    )
    .await
    {
        Ok(status) => status,
        Err(err) => {
            warn!(instance_id = %job.instance_id, "engine status check failed: {err}");
            return Ok(JobOutcome::NumberBlocked);
        }
    };
    if status.state != "open" {
        trip_disconnect(state, job, &status.state).await?;
        return Ok(JobOutcome::NumberBlocked);
    }

    if !state
        .store
        .claim_job(job.id, job.tenant_id, &config.worker_id)
        .await?
    {
        return Ok(JobOutcome::LostClaim);
    }

    if let Some(campaign_id) = job.campaign_id {
        if let Ok(campaign) = state
            .store
            .get_campaign(
                evolution_core::AuthScope::Tenant {
                    organization_id: job.organization_id,
                    tenant_id: job.tenant_id,
                },
                campaign_id,
            )
            .await
        {
            if campaign.status == CampaignStatus::Scheduled {
                let _ = state
                    .store
                    .transition_campaign(
                        job.tenant_id,
                        campaign_id,
                        CampaignStatus::Scheduled,
                        CampaignStatus::Sending,
                    )
                    .await;
            } else if campaign.status == CampaignStatus::Paused
                || !campaign.status.worker_may_claim()
            {
                state
                    .store
                    .release_claim(job.id, job.tenant_id, &config.worker_id)
                    .await?;
                return Ok(JobOutcome::Deferred);
            }
        }
    }
    if let Some(slot_id) = job.calendar_slot_id {
        if let Ok(slot) = state
            .store
            .get_calendar_slot(
                evolution_core::AuthScope::Tenant {
                    organization_id: job.organization_id,
                    tenant_id: job.tenant_id,
                },
                slot_id,
            )
            .await
        {
            if slot.status == CalendarSlotStatus::Approved {
                let _ = state
                    .store
                    .transition_calendar_slot(
                        job.tenant_id,
                        slot_id,
                        CalendarSlotStatus::Approved,
                        CalendarSlotStatus::Queued,
                    )
                    .await;
            } else if !slot.status.worker_may_claim() {
                state
                    .store
                    .release_claim(job.id, job.tenant_id, &config.worker_id)
                    .await?;
                return Ok(JobOutcome::Deferred);
            }
        }
    }

    if !state
        .store
        .try_consume_daily_send(job.instance_id, now)
        .await?
    {
        state
            .store
            .release_claim(job.id, job.tenant_id, &config.worker_id)
            .await?;
        return Ok(JobOutcome::Deferred);
    }

    if config.apply_jitter {
        match next_pace(state, job, &rendered_body, now).await? {
            PaceDecision::SendAfter(delay) => tokio::time::sleep(delay).await,
            // Resting is recorded on the number; waiting here would only hold
            // the claim. The next pass after the rest picks the job up.
            PaceDecision::RestUntil(_) => {
                put_back(state, config, job, now).await?;
                return Ok(JobOutcome::NumberBlocked);
            }
        }
    }

    if !state
        .store
        .mark_job_sending(job.id, job.tenant_id, &config.worker_id)
        .await?
    {
        return Ok(if put_back(state, config, job, now).await? {
            JobOutcome::Deferred
        } else {
            JobOutcome::LostClaim
        });
    }

    // Re-read the job: a concurrent retry must observe `sent` and skip the engine call.
    let current = state.store.get_job(job.id).await?;
    if current.status == evolution_core::OutboundJobStatus::Sent {
        return Ok(JobOutcome::Sent);
    }

    let send = state.engine.send_text(
        &instance.engine_name,
        SendTextRequest {
            to: job.recipient.clone(),
            text: rendered_body.clone(),
        },
    );
    match within(config.engine_timeout, send).await {
        Ok(sent) => {
            let marked = state
                .store
                .mark_job_sent(job.id, job.tenant_id, &sent.id)
                .await?;
            if !marked {
                // Another worker already finalized this idempotency key.
                return Ok(JobOutcome::Sent);
            }
            state
                .store
                .record_recipient_outbound(job.tenant_id, &job.recipient, now)
                .await?;
            state.store.schedule_next_step(job, now).await?;
            state
                .store
                .record_recent_send(job.instance_id, job.tenant_id, &rendered_body, now)
                .await?;
            let updated = state.store.record_send_success(job.instance_id).await?;
            state
                .store
                .append_system_audit(
                    job.organization_id,
                    Some(job.tenant_id),
                    "worker.send",
                    "outbound_job",
                    Some(job.id.to_string()),
                    serde_json::json!({
                        "idempotency_key": job.idempotency_key,
                        "instance_id": job.instance_id,
                        "recipient": job.recipient
                    }),
                )
                .await?;
            if updated.unreplied_outbound >= updated.max_unreplied_outbound {
                pause_for_one_way(state, job, &updated).await?;
            }
            finalize_parent(state, job).await?;
            Ok(JobOutcome::Sent)
        }
        Err(err) => {
            let message = err.to_string();
            // An unconfirmed send may have been delivered: fail it, never repeat it.
            let retry = !err.may_have_sent() && !matches!(err, EngineError::Invalid(_));
            state
                .store
                .mark_job_failed(job.id, job.tenant_id, &message, retry)
                .await?;
            if !retry {
                complete_campaign_if_drained(state, job).await?;
            }
            if !err.may_have_sent() {
                state.store.refund_daily_send(job.instance_id, now).await?;
            }
            let updated = state
                .store
                .record_send_error(
                    job.instance_id,
                    config.error_spike_threshold,
                    "consecutive send errors",
                )
                .await?;
            if updated.circuit_open {
                state
                    .store
                    .append_system_audit(
                        job.organization_id,
                        Some(job.tenant_id),
                        "worker.circuit_breaker",
                        "whatsapp_instance",
                        Some(job.instance_id.to_string()),
                        serde_json::json!({
                            "reason": updated.circuit_reason,
                            "consecutive_errors": updated.consecutive_errors
                        }),
                    )
                    .await?;
            }
            if let Some(slot_id) = job.calendar_slot_id {
                if updated.circuit_open || !retry {
                    let _ = state
                        .store
                        .transition_calendar_slot(
                            job.tenant_id,
                            slot_id,
                            CalendarSlotStatus::Queued,
                            CalendarSlotStatus::Failed,
                        )
                        .await;
                }
            }
            Ok(JobOutcome::Failed)
        }
    }
}

async fn complete_campaign_if_drained(
    state: &AppState,
    job: &OutboundJob,
) -> evolution_core::Result<()> {
    if let Some(campaign_id) = job.campaign_id {
        if state
            .store
            .campaign_jobs_drained(job.tenant_id, campaign_id)
            .await?
        {
            let _ = state
                .store
                .transition_campaign(
                    job.tenant_id,
                    campaign_id,
                    CampaignStatus::Sending,
                    CampaignStatus::Completed,
                )
                .await;
        }
    }
    Ok(())
}

async fn finalize_parent(state: &AppState, job: &OutboundJob) -> evolution_core::Result<()> {
    complete_campaign_if_drained(state, job).await?;
    if let Some(slot_id) = job.calendar_slot_id {
        let _ = state
            .store
            .transition_calendar_slot(
                job.tenant_id,
                slot_id,
                CalendarSlotStatus::Queued,
                CalendarSlotStatus::Sent,
            )
            .await;
    }
    Ok(())
}

async fn trip_disconnect(
    state: &AppState,
    job: &OutboundJob,
    engine_state: &str,
) -> evolution_core::Result<()> {
    state
        .store
        .trip_instance_circuit(job.instance_id, "instance disconnected")
        .await?;
    state
        .store
        .append_system_audit(
            job.organization_id,
            Some(job.tenant_id),
            "worker.circuit_breaker",
            "whatsapp_instance",
            Some(job.instance_id.to_string()),
            serde_json::json!({
                "reason": "instance disconnected",
                "engine_state": engine_state
            }),
        )
        .await?;
    info!(
        instance_id = %job.instance_id,
        "circuit breaker opened after instance disconnect"
    );
    Ok(())
}

async fn pause_for_one_way(
    state: &AppState,
    job: &OutboundJob,
    limit: &evolution_core::InstanceRateLimit,
) -> evolution_core::Result<()> {
    if limit.paused {
        return Ok(());
    }
    state
        .store
        .pause_instance_sending(job.instance_id, "one-way outbound ratio exceeded")
        .await?;
    state
        .store
        .append_system_audit(
            job.organization_id,
            Some(job.tenant_id),
            "worker.one_way_pause",
            "whatsapp_instance",
            Some(job.instance_id.to_string()),
            serde_json::json!({
                "unreplied_outbound": limit.unreplied_outbound,
                "max_unreplied_outbound": limit.max_unreplied_outbound
            }),
        )
        .await?;
    Ok(())
}

async fn load_instance(
    state: &AppState,
    job: &OutboundJob,
) -> evolution_core::Result<evolution_core::WhatsAppInstance> {
    state
        .store
        .get_instance(
            evolution_core::AuthScope::Tenant {
                organization_id: job.organization_id,
                tenant_id: job.tenant_id,
            },
            job.instance_id,
        )
        .await
}

async fn pattern_blocks_send(
    state: &AppState,
    job: &OutboundJob,
    rendered_body: &str,
    now: chrono::DateTime<Utc>,
) -> evolution_core::Result<bool> {
    let mut config = PatternMatchConfig::default();
    if job.staged_send_id.is_some() {
        // Answering five people with the same words is not a broadcast.
        config.max_similar_in_window = usize::MAX;
    }
    let sent = state
        .store
        .list_recent_sends(job.instance_id, now - ChronoDuration::hours(6))
        .await?;
    let mut similarity_window = sent.clone();
    for body in state
        .store
        .queued_bodies_for_instance(job.instance_id, job.id)
        .await?
    {
        similarity_window.push(RecentSend {
            normalized_body: evolution_core::normalize_content(&body),
            sent_at: now,
        });
    }
    let verdict =
        match evolution_core::detect_content_repetition(&similarity_window, rendered_body, &config)
        {
            PatternVerdict::Allow => evaluate_pre_send(&sent, rendered_body, now, &config),
            blocked => blocked,
        };
    match verdict {
        PatternVerdict::Allow => Ok(false),
        verdict => {
            let reason = match &verdict {
                PatternVerdict::BlockContentRepetition { .. } => "content repetition detected",
                PatternVerdict::BlockCadenceRegularity { .. } => "robotic send cadence detected",
                PatternVerdict::BlockVelocitySpike { .. } => "hourly velocity spike detected",
                PatternVerdict::Allow => unreachable!(),
            };
            state
                .store
                .pause_instance_sending(job.instance_id, reason)
                .await?;
            state
                .store
                .append_system_audit(
                    job.organization_id,
                    Some(job.tenant_id),
                    "worker.pattern_pause",
                    "whatsapp_instance",
                    Some(job.instance_id.to_string()),
                    serde_json::json!({ "reason": reason, "verdict": format!("{verdict:?}") }),
                )
                .await?;
            Ok(true)
        }
    }
}

async fn next_pace(
    state: &AppState,
    job: &OutboundJob,
    body: &str,
    now: chrono::DateTime<Utc>,
) -> evolution_core::Result<PaceDecision> {
    let config = BurstRestConfig::default();
    let current = state.store.load_pacing_state(job.instance_id).await?;
    let entropy = rand::thread_rng().gen::<u16>();
    let (decision, next) = next_burst_rest(&current, body, now, &config, entropy);
    state
        .store
        .save_pacing_state(job.instance_id, &next, Some(now))
        .await?;
    Ok(decision)
}
