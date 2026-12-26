//! Paced outbound worker with idempotent claims and per-instance anti-ban guards.

use std::time::Duration;

use chrono::{Duration as ChronoDuration, Utc};
use evolution_core::{
    evaluate_pre_send, next_burst_rest, render_spintax, BurstRestConfig, CalendarSlotStatus,
    CampaignStatus, OutboundJob, PaceDecision, PatternMatchConfig, PatternVerdict,
    RateLimitDefaults, RecentSend, SendTextRequest,
};
use rand::Rng;
use tracing::{info, warn};

use crate::AppState;

#[derive(Debug, Clone)]
pub struct WorkerConfig {
    pub worker_id: String,
    pub poll_interval: Duration,
    pub batch_size: i64,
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

pub fn spawn_worker(state: AppState, config: WorkerConfig) {
    tokio::spawn(async move {
        if let Err(err) = state.store.fail_inflight_sending_jobs().await {
            warn!("failed to quarantine in-flight jobs after restart: {err}");
        }
        loop {
            if let Err(err) = process_due_jobs(&state, &config).await {
                warn!("outbound worker tick failed: {err}");
            }
            tokio::time::sleep(config.poll_interval).await;
        }
    });
}

pub async fn process_due_jobs(
    state: &AppState,
    config: &WorkerConfig,
) -> evolution_core::Result<WorkerTick> {
    let now = config.now.unwrap_or_else(Utc::now);
    let _ = state
        .store
        .reclaim_stale_claims(now - ChronoDuration::seconds(30))
        .await?;
    let jobs = state.store.list_claimable_jobs(config.batch_size).await?;
    let mut instance_ids = Vec::new();
    for job in &jobs {
        if !instance_ids.contains(&job.instance_id) {
            instance_ids.push(job.instance_id);
        }
    }
    let instances = state.store.get_instances_by_ids(&instance_ids).await?;
    let mut tick = WorkerTick::default();
    for job in jobs {
        match process_one_job(state, config, &job, now, instances.get(&job.instance_id)).await {
            Ok(JobOutcome::Sent) => {
                tick.claimed += 1;
                tick.sent += 1;
            }
            Ok(JobOutcome::Skipped) => {
                tick.skipped += 1;
            }
            Ok(JobOutcome::Deferred) => {
                tick.deferred += 1;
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
    }
    Ok(tick)
}

enum JobOutcome {
    Sent,
    Skipped,
    Deferred,
    Failed,
    LostClaim,
}

async fn process_one_job(
    state: &AppState,
    config: &WorkerConfig,
    job: &OutboundJob,
    now: chrono::DateTime<Utc>,
    preloaded: Option<&evolution_core::WhatsAppInstance>,
) -> evolution_core::Result<JobOutcome> {
    let loaded;
    let instance = if let Some(instance) = preloaded {
        instance
    } else {
        loaded = match load_instance(state, job).await {
            Ok(instance) => instance,
            Err(_) => return Ok(JobOutcome::Deferred),
        };
        &loaded
    };
    let limit = state
        .store
        .ensure_instance_rate_limit(instance, &RateLimitDefaults::default())
        .await?;

    if limit.paused || limit.circuit_open {
        return Ok(JobOutcome::Deferred);
    }
    if evolution_core::in_quiet_hours_tz(
        now,
        limit.quiet_hours_start,
        limit.quiet_hours_end,
        &limit.timezone,
    ) {
        return Ok(JobOutcome::Deferred);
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
    {
        return Ok(JobOutcome::Deferred);
    }
    if limit.unreplied_outbound >= limit.max_unreplied_outbound {
        pause_for_one_way(state, job, &limit).await?;
        return Ok(JobOutcome::Deferred);
    }

    let rendered_body = render_spintax(&job.body, &job.idempotency_key);
    if config.enforce_pattern_matchers {
        if pattern_blocks_send(state, job, &rendered_body, now).await? {
            return Ok(JobOutcome::Deferred);
        }
        let pacing = state.store.load_pacing_state(job.instance_id).await?;
        if pacing.rest_until.is_some_and(|until| now < until) {
            return Ok(JobOutcome::Deferred);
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

    let status = state
        .engine
        .instance_status(&instance.engine_name)
        .await
        .map_err(evolution_core::CoreError::from)?;
    if status.state != "open" {
        trip_disconnect(state, job, &status.state).await?;
        return Ok(JobOutcome::Deferred);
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
                state.store.release_claim(job.id, job.tenant_id).await?;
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
                state.store.release_claim(job.id, job.tenant_id).await?;
                return Ok(JobOutcome::Deferred);
            }
        }
    }

    if !state
        .store
        .try_consume_daily_send(job.instance_id, now)
        .await?
    {
        state.store.release_claim(job.id, job.tenant_id).await?;
        return Ok(JobOutcome::Deferred);
    }

    if config.apply_jitter {
        let delay = humanized_delay(state, job, &rendered_body, now).await?;
        if delay > Duration::ZERO {
            tokio::time::sleep(delay).await;
        }
    }

    if !state.store.mark_job_sending(job.id, job.tenant_id).await? {
        return Ok(JobOutcome::LostClaim);
    }

    // Re-read the job: a concurrent retry must observe `sent` and skip the engine call.
    let current = state.store.get_job(job.id).await?;
    if current.status == evolution_core::OutboundJobStatus::Sent {
        return Ok(JobOutcome::Sent);
    }

    match state
        .engine
        .send_text(
            &instance.engine_name,
            SendTextRequest {
                to: job.recipient.clone(),
                text: rendered_body.clone(),
            },
        )
        .await
    {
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
            state
                .store
                .mark_job_failed(job.id, job.tenant_id, &message, true)
                .await?;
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
                if updated.circuit_open {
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

async fn finalize_parent(state: &AppState, job: &OutboundJob) -> evolution_core::Result<()> {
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
    let config = PatternMatchConfig::default();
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

async fn humanized_delay(
    state: &AppState,
    job: &OutboundJob,
    body: &str,
    now: chrono::DateTime<Utc>,
) -> evolution_core::Result<Duration> {
    let config = BurstRestConfig::default();
    let current = state.store.load_pacing_state(job.instance_id).await?;
    let entropy = rand::thread_rng().gen::<u16>();
    let (decision, next) = next_burst_rest(&current, body, now, &config, entropy);
    state
        .store
        .save_pacing_state(job.instance_id, &next, Some(now))
        .await?;
    Ok(match decision {
        PaceDecision::SendAfter(delay) => delay,
        PaceDecision::RestUntil(until) => {
            let millis = (until - now).num_milliseconds().max(0) as u64;
            Duration::from_millis(millis)
        }
    })
}
