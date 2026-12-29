//! Durable fan-out to tenant subscribers.
//!
//! The inbound message and its deliveries are committed together, then sent
//! from here. Each subscriber has its own lane, so a slow one delays only
//! itself. Delivery is at least once: the event `id` stays the same on a
//! repeat, so receivers can drop duplicates.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use chrono::{Duration as ChronoDuration, Utc};
use evolution_core::{DueDelivery, WebhookSubscriptionId};
use parking_lot::Mutex;
use tracing::warn;

use crate::AppState;

const PER_SUBSCRIBER: i64 = 50;
const POLL: Duration = Duration::from_millis(250);
/// Waits after each failed attempt. The attempt after the last one is final.
const BACKOFF_SECS: [i64; 6] = [5, 30, 120, 600, 3_600, 21_600];

type Lanes = Vec<(WebhookSubscriptionId, Vec<DueDelivery>)>;

struct LaneGuard {
    busy: Arc<Mutex<HashSet<WebhookSubscriptionId>>>,
    id: WebhookSubscriptionId,
}

impl Drop for LaneGuard {
    fn drop(&mut self) {
        self.busy.lock().remove(&self.id);
    }
}

pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        let busy: Arc<Mutex<HashSet<WebhookSubscriptionId>>> = Arc::default();
        loop {
            match due_lanes(&state).await {
                Ok(lanes) => {
                    for (id, due) in lanes {
                        if !busy.lock().insert(id) {
                            continue;
                        }
                        let guard = LaneGuard {
                            busy: Arc::clone(&busy),
                            id,
                        };
                        let state = state.clone();
                        tokio::spawn(async move {
                            let sent = run_lane(&state, due).await;
                            drop(guard);
                            // More may have queued behind a full lane.
                            if sent > 0 {
                                state.deliveries.notify_one();
                            }
                        });
                    }
                }
                Err(err) => warn!("reading due deliveries failed: {err}"),
            }
            tokio::select! {
                () = state.deliveries.notified() => {}
                () = tokio::time::sleep(POLL) => {}
            }
        }
    });
}

/// One pass over everything due. Returns how many were delivered.
pub async fn deliver_due(state: &AppState) -> evolution_core::Result<usize> {
    let mut running = tokio::task::JoinSet::new();
    for (_, due) in due_lanes(state).await? {
        let state = state.clone();
        running.spawn(async move { run_lane(&state, due).await });
    }
    let mut delivered = 0;
    while let Some(lane) = running.join_next().await {
        delivered += lane.unwrap_or_default();
    }
    Ok(delivered)
}

async fn due_lanes(state: &AppState) -> evolution_core::Result<Lanes> {
    let mut lanes: Lanes = Vec::new();
    for due in state
        .store
        .list_due_deliveries(PER_SUBSCRIBER, Utc::now())
        .await?
    {
        match lanes.iter_mut().find(|(id, _)| *id == due.subscription_id) {
            Some((_, lane)) => lane.push(due),
            None => lanes.push((due.subscription_id, vec![due])),
        }
    }
    Ok(lanes)
}

/// Deliver in order. A failure ends the lane until that delivery is due again
/// or the next pass, so a dead subscriber costs one timeout, not fifty.
async fn run_lane(state: &AppState, due: Vec<DueDelivery>) -> usize {
    let mut delivered = 0;
    for delivery in due {
        match attempt(state, &delivery).await {
            Ok(true) => delivered += 1,
            Ok(false) => break,
            Err(err) => {
                warn!(delivery_id = %delivery.id, "recording a delivery failed: {err}");
                break;
            }
        }
    }
    delivered
}

async fn attempt(state: &AppState, delivery: &DueDelivery) -> evolution_core::Result<bool> {
    let attempts = delivery.attempts + 1;
    let answer = state
        .http
        .post(&delivery.url)
        .header("content-type", "application/json")
        .body(delivery.payload.clone())
        .send()
        .await;
    let (code, error) = match answer {
        Ok(response) if response.status().is_success() => {
            state
                .store
                .record_delivery_attempt(
                    delivery.id,
                    "delivered",
                    attempts,
                    Some(response.status().as_u16().into()),
                    None,
                    None,
                )
                .await?;
            return Ok(true);
        }
        Ok(response) => {
            let code = response.status().as_u16();
            (
                Some(i64::from(code)),
                format!("subscriber returned HTTP {code}"),
            )
        }
        // The URL may carry a secret in its path or query.
        Err(err) => (None, err.without_url().to_string()),
    };
    let wait = usize::try_from(delivery.attempts)
        .ok()
        .and_then(|index| BACKOFF_SECS.get(index));
    state
        .store
        .record_delivery_attempt(
            delivery.id,
            if wait.is_some() { "pending" } else { "failed" },
            attempts,
            code,
            Some(error),
            wait.map(|secs| Utc::now() + ChronoDuration::seconds(*secs)),
        )
        .await?;
    Ok(false)
}
