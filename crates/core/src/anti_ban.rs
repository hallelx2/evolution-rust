//! Behavioral pattern matchers and pattern breakers for outbound anti-ban pacing.

use std::collections::HashSet;
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use sha2::{Digest, Sha256};
use sqlx::Row;

use crate::error::Result;
use crate::ids::{InstanceId, TenantId};
use crate::store::{parse_time, Store};

const SIMILARITY_THRESHOLD: f64 = 0.85;
const DEFAULT_MAX_SIMILAR: usize = 3;
const CADENCE_MIN_SAMPLES: usize = 5;
const CADENCE_MAX_CV: f64 = 0.08;
const VELOCITY_SPIKE_MULTIPLIER: f64 = 3.0;
const VELOCITY_MIN_BASELINE: f64 = 4.0;

#[derive(Debug, Clone)]
pub struct PatternMatchConfig {
    pub similarity_threshold: f64,
    pub max_similar_in_window: usize,
    pub window: ChronoDuration,
    pub cadence_min_samples: usize,
    pub cadence_max_cv: f64,
    pub velocity_spike_multiplier: f64,
}

impl Default for PatternMatchConfig {
    fn default() -> Self {
        Self {
            similarity_threshold: SIMILARITY_THRESHOLD,
            max_similar_in_window: DEFAULT_MAX_SIMILAR,
            window: ChronoDuration::hours(1),
            cadence_min_samples: CADENCE_MIN_SAMPLES,
            cadence_max_cv: CADENCE_MAX_CV,
            velocity_spike_multiplier: VELOCITY_SPIKE_MULTIPLIER,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum PatternVerdict {
    Allow,
    BlockContentRepetition { similar_count: usize },
    BlockCadenceRegularity { coefficient_of_variation: f64 },
    BlockVelocitySpike { current_hour: usize, baseline: f64 },
}

#[derive(Debug, Clone)]
pub struct RecentSend {
    pub normalized_body: String,
    pub sent_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct BurstRestConfig {
    pub burst_min: u8,
    pub burst_max: u8,
    pub typing_ms_per_char: u64,
    pub typing_ms_min: u64,
    pub typing_ms_max: u64,
    pub rest_ms_min: u64,
    pub rest_ms_max: u64,
}

impl Default for BurstRestConfig {
    fn default() -> Self {
        Self {
            burst_min: 2,
            burst_max: 5,
            typing_ms_per_char: 35,
            typing_ms_min: 400,
            typing_ms_max: 4_000,
            rest_ms_min: 8_000,
            rest_ms_max: 25_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BurstRestState {
    pub burst_count: u8,
    pub burst_target: u8,
    pub rest_until: Option<DateTime<Utc>>,
}

impl Default for BurstRestState {
    fn default() -> Self {
        Self {
            burst_count: 0,
            burst_target: 3,
            rest_until: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaceDecision {
    SendAfter(Duration),
    RestUntil(DateTime<Utc>),
}

/// Lowercase, strip punctuation, and collapse whitespace so cosmetic variants match.
pub fn normalize_content(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_space = true;
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            out.extend(ch.to_lowercase());
            last_space = false;
        } else if !last_space {
            out.push(' ');
            last_space = true;
        }
    }
    out.trim().to_string()
}

pub fn content_hash(text: &str) -> String {
    hex::encode(Sha256::digest(normalize_content(text).as_bytes()))
}

pub fn token_set(text: &str) -> HashSet<String> {
    normalize_content(text)
        .split_whitespace()
        .map(ToOwned::to_owned)
        .collect()
}

pub fn jaccard_similarity(left: &str, right: &str) -> f64 {
    let a = token_set(left);
    let b = token_set(right);
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    let intersection = a.intersection(&b).count() as f64;
    let union = a.union(&b).count() as f64;
    if union == 0.0 {
        0.0
    } else {
        intersection / union
    }
}

pub fn similar_count(recent: &[RecentSend], candidate: &str, threshold: f64) -> usize {
    recent
        .iter()
        .filter(|sample| jaccard_similarity(&sample.normalized_body, candidate) >= threshold)
        .count()
}

pub fn detect_content_repetition(
    recent: &[RecentSend],
    candidate: &str,
    config: &PatternMatchConfig,
) -> PatternVerdict {
    let similar = similar_count(recent, candidate, config.similarity_threshold);
    if similar >= config.max_similar_in_window {
        PatternVerdict::BlockContentRepetition {
            similar_count: similar,
        }
    } else {
        PatternVerdict::Allow
    }
}

pub fn interarrival_seconds(timestamps: &[DateTime<Utc>]) -> Vec<f64> {
    timestamps
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).num_milliseconds() as f64 / 1000.0)
        .collect()
}

pub fn coefficient_of_variation(values: &[f64]) -> Option<f64> {
    if values.len() < 2 {
        return None;
    }
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    if mean <= f64::EPSILON {
        return Some(0.0);
    }
    let variance = values
        .iter()
        .map(|value| {
            let delta = value - mean;
            delta * delta
        })
        .sum::<f64>()
        / values.len() as f64;
    Some(variance.sqrt() / mean)
}

pub fn detect_cadence_regularity(
    timestamps: &[DateTime<Utc>],
    config: &PatternMatchConfig,
) -> PatternVerdict {
    if timestamps.len() < config.cadence_min_samples {
        return PatternVerdict::Allow;
    }
    let intervals = interarrival_seconds(timestamps);
    match coefficient_of_variation(&intervals) {
        Some(cv) if cv <= config.cadence_max_cv => PatternVerdict::BlockCadenceRegularity {
            coefficient_of_variation: cv,
        },
        _ => PatternVerdict::Allow,
    }
}

pub fn hourly_baseline(timestamps: &[DateTime<Utc>], now: DateTime<Utc>) -> f64 {
    let mut buckets = [0usize; 6];
    for ts in timestamps {
        let hours_ago = (now - *ts).num_hours();
        if (1..=6).contains(&hours_ago) {
            buckets[(hours_ago - 1) as usize] += 1;
        }
    }
    let observed: Vec<usize> = buckets.into_iter().filter(|count| *count > 0).collect();
    if observed.is_empty() {
        0.0
    } else {
        observed.iter().sum::<usize>() as f64 / observed.len() as f64
    }
}

pub fn current_hour_count(timestamps: &[DateTime<Utc>], now: DateTime<Utc>) -> usize {
    timestamps
        .iter()
        .filter(|ts| now.signed_duration_since(**ts) < ChronoDuration::hours(1))
        .count()
}

pub fn detect_velocity_spike(
    timestamps: &[DateTime<Utc>],
    now: DateTime<Utc>,
    config: &PatternMatchConfig,
) -> PatternVerdict {
    let baseline = hourly_baseline(timestamps, now);
    let current = current_hour_count(timestamps, now);
    if baseline >= VELOCITY_MIN_BASELINE
        && (current as f64) > baseline * config.velocity_spike_multiplier
    {
        PatternVerdict::BlockVelocitySpike {
            current_hour: current,
            baseline,
        }
    } else {
        PatternVerdict::Allow
    }
}

pub fn evaluate_pre_send(
    recent: &[RecentSend],
    candidate: &str,
    now: DateTime<Utc>,
    config: &PatternMatchConfig,
) -> PatternVerdict {
    let windowed: Vec<RecentSend> = recent
        .iter()
        .filter(|sample| now.signed_duration_since(sample.sent_at) <= config.window)
        .cloned()
        .collect();
    match detect_content_repetition(&windowed, candidate, config) {
        PatternVerdict::Allow => {}
        blocked => return blocked,
    }
    let mut timestamps: Vec<DateTime<Utc>> = recent.iter().map(|sample| sample.sent_at).collect();
    timestamps.sort();
    match detect_cadence_regularity(&timestamps, config) {
        PatternVerdict::Allow => {}
        blocked => return blocked,
    }
    detect_velocity_spike(&timestamps, now, config)
}

/// Expand `{a|b|c}` groups. Choice is deterministic for a given idempotency key
/// so retries stay identical, while different keys (recipients/steps) diverge.
pub fn render_spintax(template: &str, idempotency_key: &str) -> String {
    let mut output = String::with_capacity(template.len());
    let chars: Vec<char> = template.chars().collect();
    let mut index = 0;
    let mut group_index = 0usize;
    while index < chars.len() {
        if chars[index] == '{' {
            if let Some(end) = find_matching_brace(&chars, index) {
                let inner: String = chars[index + 1..end].iter().collect();
                let options = split_top_level_options(&inner);
                if options.len() > 1 {
                    let pick = deterministic_index(idempotency_key, group_index, options.len());
                    output.push_str(&render_spintax(&options[pick], idempotency_key));
                    group_index += 1;
                    index = end + 1;
                    continue;
                }
            }
        }
        output.push(chars[index]);
        index += 1;
    }
    output
}

fn find_matching_brace(chars: &[char], start: usize) -> Option<usize> {
    let mut depth = 0;
    for (offset, ch) in chars[start..].iter().enumerate() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(start + offset);
                }
            }
            _ => {}
        }
    }
    None
}

fn split_top_level_options(inner: &str) -> Vec<String> {
    let mut options = Vec::new();
    let mut current = String::new();
    let mut depth = 0;
    for ch in inner.chars() {
        match ch {
            '{' => {
                depth += 1;
                current.push(ch);
            }
            '}' => {
                depth -= 1;
                current.push(ch);
            }
            '|' if depth == 0 => {
                options.push(current);
                current = String::new();
            }
            _ => current.push(ch),
        }
    }
    options.push(current);
    options
}

fn deterministic_index(idempotency_key: &str, group_index: usize, option_count: usize) -> usize {
    let mut hasher = Sha256::new();
    hasher.update(idempotency_key.as_bytes());
    hasher.update(b":");
    hasher.update(group_index.to_string().as_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&digest[..8]);
    (u64::from_be_bytes(bytes) as usize) % option_count
}

pub fn typing_delay(body: &str, config: &BurstRestConfig) -> Duration {
    let millis = (body.chars().count() as u64)
        .saturating_mul(config.typing_ms_per_char)
        .clamp(config.typing_ms_min, config.typing_ms_max);
    Duration::from_millis(millis)
}

pub fn choose_burst_target(config: &BurstRestConfig, entropy: u8) -> u8 {
    let span = config.burst_max.saturating_sub(config.burst_min) + 1;
    config.burst_min + (entropy % span)
}

pub fn choose_rest_ms(config: &BurstRestConfig, entropy: u16) -> u64 {
    let span = config.rest_ms_max.saturating_sub(config.rest_ms_min) + 1;
    config.rest_ms_min + u64::from(entropy) % span
}

/// Decide the next humanized delay. After `burst_target` sends, rest.
pub fn next_burst_rest(
    state: &BurstRestState,
    body: &str,
    now: DateTime<Utc>,
    config: &BurstRestConfig,
    entropy: u16,
) -> (PaceDecision, BurstRestState) {
    if let Some(rest_until) = state.rest_until {
        if now < rest_until {
            return (PaceDecision::RestUntil(rest_until), state.clone());
        }
    }
    let mut next = state.clone();
    if next.rest_until.is_some_and(|until| now >= until) {
        next.burst_count = 0;
        next.burst_target = choose_burst_target(config, entropy as u8);
        next.rest_until = None;
    }
    if next.burst_target < config.burst_min || next.burst_target > config.burst_max {
        next.burst_target = choose_burst_target(config, entropy as u8);
    }
    if next.burst_count >= next.burst_target {
        let rest_ms = choose_rest_ms(config, entropy);
        let rest_until = now + ChronoDuration::milliseconds(rest_ms as i64);
        next.burst_count = 0;
        next.burst_target = choose_burst_target(config, entropy.wrapping_add(1) as u8);
        next.rest_until = Some(rest_until);
        return (PaceDecision::RestUntil(rest_until), next);
    }
    next.burst_count = next.burst_count.saturating_add(1);
    (PaceDecision::SendAfter(typing_delay(body, config)), next)
}

impl Store {
    pub async fn list_recent_sends(
        &self,
        instance_id: InstanceId,
        since: DateTime<Utc>,
    ) -> Result<Vec<RecentSend>> {
        let rows = sqlx::query(
            "SELECT normalized_body, sent_at FROM instance_recent_sends
             WHERE instance_id = ? AND sent_at >= ?
             ORDER BY sent_at",
        )
        .bind(instance_id.to_string())
        .bind(since.to_rfc3339())
        .fetch_all(self.reader())
        .await?;
        rows.iter()
            .map(|row| {
                Ok(RecentSend {
                    normalized_body: row.try_get("normalized_body")?,
                    sent_at: parse_time(row.try_get::<String, _>("sent_at")?)?,
                })
            })
            .collect()
    }

    pub async fn record_recent_send(
        &self,
        instance_id: InstanceId,
        tenant_id: TenantId,
        body: &str,
        sent_at: DateTime<Utc>,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO instance_recent_sends
             (id, instance_id, tenant_id, content_hash, normalized_body, sent_at)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(instance_id.to_string())
        .bind(tenant_id.to_string())
        .bind(content_hash(body))
        .bind(normalize_content(body))
        .bind(sent_at.to_rfc3339())
        .execute(self.pool())
        .await?;
        Ok(())
    }

    pub async fn load_pacing_state(&self, instance_id: InstanceId) -> Result<BurstRestState> {
        let row = sqlx::query(
            "SELECT burst_count, burst_target, rest_until
             FROM instance_pacing_state WHERE instance_id = ?",
        )
        .bind(instance_id.to_string())
        .fetch_optional(self.reader())
        .await?;
        let Some(row) = row else {
            return Ok(BurstRestState::default());
        };
        let rest_raw: Option<String> = row.try_get("rest_until")?;
        Ok(BurstRestState {
            burst_count: row.try_get::<i64, _>("burst_count")? as u8,
            burst_target: row.try_get::<i64, _>("burst_target")? as u8,
            rest_until: rest_raw.map(parse_time).transpose()?,
        })
    }

    pub async fn save_pacing_state(
        &self,
        instance_id: InstanceId,
        state: &BurstRestState,
        last_send_at: Option<DateTime<Utc>>,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO instance_pacing_state
             (instance_id, burst_count, burst_target, rest_until, last_send_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT (instance_id) DO UPDATE SET
                burst_count = excluded.burst_count,
                burst_target = excluded.burst_target,
                rest_until = excluded.rest_until,
                last_send_at = excluded.last_send_at,
                updated_at = excluded.updated_at",
        )
        .bind(instance_id.to_string())
        .bind(i64::from(state.burst_count))
        .bind(i64::from(state.burst_target))
        .bind(state.rest_until.map(|ts| ts.to_rfc3339()))
        .bind(last_send_at.map(|ts| ts.to_rfc3339()))
        .bind(Utc::now().to_rfc3339())
        .execute(self.pool())
        .await?;
        Ok(())
    }

    pub async fn queued_bodies_for_instance(
        &self,
        instance_id: InstanceId,
        exclude_job_id: crate::ids::OutboundJobId,
    ) -> Result<Vec<String>> {
        let rows = sqlx::query(
            "SELECT body FROM outbound_jobs
             WHERE instance_id = ? AND id != ? AND staged_send_id IS NULL
               AND status IN ('pending', 'claimed', 'sending')",
        )
        .bind(instance_id.to_string())
        .bind(exclude_job_id.to_string())
        .fetch_all(self.reader())
        .await?;
        rows.iter()
            .map(|row| row.try_get::<String, _>("body"))
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn ts(minute: i64) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap() + ChronoDuration::minutes(minute)
    }

    #[test]
    fn content_similarity_blocks_near_identical_cold_messages() {
        let recent = vec![
            RecentSend {
                normalized_body: normalize_content("Hi there, following up on our offer today"),
                sent_at: ts(0),
            },
            RecentSend {
                normalized_body: normalize_content("Hi there, following up on our offer today!"),
                sent_at: ts(1),
            },
            RecentSend {
                normalized_body: normalize_content("Hi there, following up on our offer today."),
                sent_at: ts(2),
            },
        ];
        let verdict = detect_content_repetition(
            &recent,
            "Hi there, following up on our offer today",
            &PatternMatchConfig::default(),
        );
        assert!(matches!(
            verdict,
            PatternVerdict::BlockContentRepetition { similar_count: 3 }
        ));

        let varied = detect_content_repetition(
            &recent,
            "Can we book a call next Tuesday afternoon?",
            &PatternMatchConfig::default(),
        );
        assert_eq!(varied, PatternVerdict::Allow);
    }

    #[test]
    fn cadence_regularity_and_velocity_spike_are_detected() {
        let regular: Vec<DateTime<Utc>> = (0..6).map(ts).collect();
        let verdict = detect_cadence_regularity(&regular, &PatternMatchConfig::default());
        assert!(matches!(
            verdict,
            PatternVerdict::BlockCadenceRegularity { .. }
        ));

        let irregular = vec![ts(0), ts(1), ts(4), ts(5), ts(11), ts(12)];
        assert_eq!(
            detect_cadence_regularity(&irregular, &PatternMatchConfig::default()),
            PatternVerdict::Allow
        );

        let now = Utc.with_ymd_and_hms(2026, 1, 1, 18, 0, 0).unwrap();
        let mut history = Vec::new();
        for hour in 1..=4 {
            for n in 0..5 {
                history.push(now - ChronoDuration::hours(hour) + ChronoDuration::minutes(n));
            }
        }
        for n in 0..20 {
            history.push(now - ChronoDuration::minutes(n));
        }
        let spike = detect_velocity_spike(&history, now, &PatternMatchConfig::default());
        assert!(matches!(spike, PatternVerdict::BlockVelocitySpike { .. }));
    }

    #[test]
    fn burst_and_rest_pacing_uses_typing_delay_then_rest() {
        let config = BurstRestConfig::default();
        let now = ts(0);
        let state = BurstRestState {
            burst_count: 0,
            burst_target: 2,
            rest_until: None,
        };
        let (first, state) = next_burst_rest(&state, "hello", now, &config, 1);
        assert!(matches!(first, PaceDecision::SendAfter(_)));
        let PaceDecision::SendAfter(delay) = first else {
            panic!("expected typing delay");
        };
        assert!(delay >= Duration::from_millis(config.typing_ms_min));
        assert!(typing_delay("hi", &config) <= typing_delay(&"x".repeat(200), &config));

        let (second, state) = next_burst_rest(&state, "hello again", now, &config, 2);
        assert!(matches!(second, PaceDecision::SendAfter(_)));
        let (third, rested) = next_burst_rest(&state, "one more", now, &config, 3);
        match third {
            PaceDecision::RestUntil(until) => assert!(until > now),
            PaceDecision::SendAfter(_) => panic!("burst should rest after target"),
        }
        assert_eq!(rested.burst_count, 0);
        let (during_rest, _) = next_burst_rest(&rested, "later", now, &config, 4);
        assert!(matches!(during_rest, PaceDecision::RestUntil(_)));
    }

    #[test]
    fn spintax_is_deterministic_per_idempotency_key() {
        let template = "{Hi|Hello|Hey} {there|friend}, {quick|short} note";
        let key_a = "tenant:111:step-1";
        let key_b = "tenant:222:step-1";
        let first = render_spintax(template, key_a);
        let retry = render_spintax(template, key_a);
        let other = render_spintax(template, key_b);
        assert_eq!(first, retry);
        assert!(!first.contains('{') && !first.contains('|'));
        assert_ne!(first, template);
        // Different recipients should be able to diverge; if a collision occurs the
        // renderer is still valid as long as each key stays stable.
        let _ = other;
        let variants: HashSet<String> = (0..12)
            .map(|n| render_spintax(template, &format!("tenant:{n}:step-1")))
            .collect();
        assert!(
            variants.len() > 1,
            "spintax should vary across recipients: {variants:?}"
        );
    }
}
