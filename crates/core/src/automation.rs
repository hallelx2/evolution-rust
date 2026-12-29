//! Rules that act on incoming messages.
//!
//! A message is queued for the rules in the transaction that stores it, and
//! everything the rules do for it happens in the one that takes it off the
//! queue. Nothing here talks to WhatsApp: a reply becomes a draft, or a job
//! for the outbound worker, which applies its own checks.

use chrono::{DateTime, Datelike, Duration, Utc, Weekday};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use sqlx::{Row, SqliteConnection};

use crate::coalesce::apply_audit;
use crate::error::{CoreError, Result};
use crate::ids::{
    AuditLogId, AutomationRuleId, ContactNoteId, InstanceId, OrganizationId, StagedSendId,
    TenantId, WebhookDeliveryId, WebhookSubscriptionId,
};
use crate::inbox::{inbound_from_row, insert_delivery, message_event, InboundMessage};
use crate::models::{AuditLog, AuthScope, StagedSend, StagedSendStatus};
use crate::outreach::{
    in_quiet_hours_tz, normalize_timezone, queue_staged_send, recipient_key,
    timezone_offset_minutes, RateLimitDefaults,
};
use crate::store::{parse_id, parse_time, Store, WORKER_ACTOR_ID};

const MAX_RULES: i64 = 100;
const MAX_PARTS: usize = 5;
const MAX_WORDS: usize = 50;
const MAX_TEXT: usize = 4096;
const MAX_PATTERN: usize = 500;
const MAX_ATTEMPTS: i64 = 5;
/// Automatic replies to one chat in a day, whatever the cooldown is set to.
/// It is what ends a conversation with another bot.
const MAX_REPLIES_A_DAY: i64 = 3;
/// An older message is answered with a draft, not at once: after downtime the
/// conversation may have moved on.
const FRESH_SECS: i64 = 600;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Condition {
    /// Any of these words or phrases, whatever the case and punctuation.
    Keyword {
        words: Vec<String>,
        /// The word must be the whole message: "stop", not "don't stop".
        #[serde(default)]
        whole_message: bool,
    },
    Regex {
        pattern: String,
    },
    /// Nothing was sent or received in this chat before.
    FirstContact,
    /// Received outside opening hours.
    OutOfHours {
        /// Hours of the day, 0 to 23. Closing before opening runs past midnight.
        open: i64,
        close: i64,
        timezone: String,
        /// Open days, such as `["mon", "tue"]`. Empty means every day.
        #[serde(default)]
        days: Vec<Day>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Day {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

impl From<Weekday> for Day {
    fn from(day: Weekday) -> Self {
        match day {
            Weekday::Mon => Self::Mon,
            Weekday::Tue => Self::Tue,
            Weekday::Wed => Self::Wed,
            Weekday::Thu => Self::Thu,
            Weekday::Fri => Self::Fri,
            Weekday::Sat => Self::Sat,
            Weekday::Sun => Self::Sun,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    /// A draft, or a send when the number has auto-send on.
    Reply {
        text: String,
    },
    OptOut,
    /// Added to the contact's notes.
    Note {
        text: String,
    },
    /// Send an `automation.matched` event to one webhook subscriber.
    Notify {
        subscription_id: WebhookSubscriptionId,
    },
}

/// What a caller sends to create or replace a rule.
#[derive(Debug, Clone, Deserialize)]
pub struct RuleInput {
    pub instance_id: Option<InstanceId>,
    pub name: String,
    #[serde(default = "enabled")]
    pub enabled: bool,
    /// All of these must hold.
    pub when: Vec<Condition>,
    pub then: Vec<Action>,
}

impl Action {
    fn kind(&self) -> &'static str {
        match self {
            Self::Reply { .. } => "reply",
            Self::OptOut => "opt_out",
            Self::Note { .. } => "note",
            Self::Notify { .. } => "notify",
        }
    }
}

fn enabled() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AutomationRule {
    pub id: AutomationRuleId,
    pub organization_id: OrganizationId,
    pub tenant_id: TenantId,
    pub instance_id: Option<InstanceId>,
    pub name: String,
    pub enabled: bool,
    pub when: Vec<Condition>,
    pub then: Vec<Action>,
    pub run_count: i64,
    pub last_run_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

fn invalid<T>(message: impl Into<String>) -> Result<T> {
    Err(CoreError::Invalid(message.into()))
}

fn check_text(text: &str, what: &str) -> Result<()> {
    if text.trim().is_empty() || text.chars().count() > MAX_TEXT {
        return invalid(format!("{what} needs 1 to {MAX_TEXT} characters"));
    }
    Ok(())
}

fn compile(pattern: &str) -> Result<Regex> {
    // This engine runs in linear time, so a pattern cannot hang the runner.
    RegexBuilder::new(pattern)
        .size_limit(1 << 20)
        .build()
        .map_err(|err| CoreError::Invalid(format!("regex: {err}")))
}

fn tokens(text: &str) -> Vec<String> {
    text.to_lowercase()
        .replace(['\'', '’'], "")
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

impl RuleInput {
    fn validate(&self) -> Result<()> {
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > 80 {
            return invalid("name needs 1 to 80 characters");
        }
        for (count, what) in [(self.when.len(), "when"), (self.then.len(), "then")] {
            if !(1..=MAX_PARTS).contains(&count) {
                return invalid(format!("{what} needs 1 to {MAX_PARTS} entries"));
            }
        }
        for condition in &self.when {
            match condition {
                Condition::Keyword { words, .. } => {
                    if !(1..=MAX_WORDS).contains(&words.len())
                        || words
                            .iter()
                            .any(|word| tokens(word).is_empty() || word.chars().count() > 100)
                    {
                        return invalid(format!(
                            "keyword needs 1 to {MAX_WORDS} words of letters or digits"
                        ));
                    }
                }
                Condition::Regex { pattern } => {
                    if pattern.is_empty() || pattern.len() > MAX_PATTERN {
                        return invalid(format!("regex needs 1 to {MAX_PATTERN} characters"));
                    }
                    compile(pattern)?;
                }
                Condition::FirstContact => {}
                Condition::OutOfHours {
                    open,
                    close,
                    timezone,
                    ..
                } => {
                    if !(0..=23).contains(open) || !(0..=23).contains(close) || open == close {
                        return invalid("open and close must be different hours, 0 to 23");
                    }
                    normalize_timezone(timezone)?;
                }
            }
        }
        for action in &self.then {
            match action {
                Action::Reply { text } => check_text(text, "reply")?,
                Action::Note { text } => check_text(text, "note")?,
                Action::OptOut | Action::Notify { .. } => {}
            }
        }
        let replies = self
            .then
            .iter()
            .filter(|action| matches!(action, Action::Reply { .. }));
        if replies.count() > 1 {
            return invalid("a rule can reply once");
        }
        if self.then.contains(&Action::OptOut)
            && self
                .then
                .iter()
                .any(|action| matches!(action, Action::Reply { .. }))
        {
            return invalid("a rule cannot opt a contact out and reply to them");
        }
        Ok(())
    }
}

impl Condition {
    /// Conditions that need only the message. `FirstContact` needs the chat's
    /// history, which is read in the transaction.
    fn matches(&self, message: &InboundMessage) -> bool {
        let text = message.text.as_deref().unwrap_or_default();
        match self {
            Self::Keyword {
                words,
                whole_message,
            } => {
                let said = tokens(text);
                words.iter().map(|word| tokens(word)).any(|word| {
                    if word.is_empty() {
                        false
                    } else if *whole_message {
                        said == word
                    } else {
                        said.windows(word.len()).any(|part| part == word)
                    }
                })
            }
            Self::Regex { pattern } => compile(pattern).is_ok_and(|regex| regex.is_match(text)),
            Self::FirstContact => true,
            Self::OutOfHours {
                open,
                close,
                timezone,
                days,
            } => {
                let at = received_at(message);
                if in_quiet_hours_tz(at, Some(*close), Some(*open), timezone) {
                    return true;
                }
                // Hours past midnight belong to the day the shift began.
                let mut local =
                    at + Duration::minutes(i64::from(timezone_offset_minutes(timezone, at)));
                if open > close && i64::from(chrono::Timelike::hour(&local)) < *close {
                    local -= Duration::days(1);
                }
                !days.is_empty() && !days.contains(&local.weekday().into())
            }
        }
    }
}

/// When the person sent it. The sender's clock is not trusted to be ahead.
fn received_at(message: &InboundMessage) -> DateTime<Utc> {
    message
        .message_timestamp
        .and_then(|secs| DateTime::from_timestamp(secs, 0))
        .filter(|at| *at > DateTime::UNIX_EPOCH)
        .map_or(message.created_at, |at| at.min(message.created_at))
}

/// Queue a stored message for the rules. Runs inside the transaction that
/// stores it. Our own messages and group chats are never queued.
pub(crate) async fn queue_message(
    conn: &mut SqliteConnection,
    message: &InboundMessage,
) -> Result<()> {
    let one_person =
        message.chat_id.ends_with("@s.whatsapp.net") || message.chat_id.ends_with("@lid");
    if message.from_me || !one_person {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO automation_queue (message_id)
         SELECT ?1 WHERE EXISTS (
             SELECT 1 FROM automation_rules
             WHERE tenant_id = ?2 AND enabled = 1
               AND (instance_id IS NULL OR instance_id = ?3))",
    )
    .bind(message.id.to_string())
    .bind(message.tenant_id.to_string())
    .bind(message.instance_id.to_string())
    .execute(conn)
    .await?;
    Ok(())
}

impl Store {
    pub async fn list_automation_rules(
        &self,
        scope: AuthScope,
        tenant_id: TenantId,
    ) -> Result<Vec<AutomationRule>> {
        self.administer(scope, tenant_id).await?;
        let rows = sqlx::query(
            "SELECT * FROM automation_rules WHERE tenant_id = ? ORDER BY created_at, id",
        )
        .bind(tenant_id.to_string())
        .fetch_all(self.reader())
        .await?;
        rows.iter().map(rule_from_row).collect()
    }

    pub async fn get_automation_rule(
        &self,
        scope: AuthScope,
        id: AutomationRuleId,
    ) -> Result<AutomationRule> {
        let row = sqlx::query("SELECT * FROM automation_rules WHERE id = ?")
            .bind(id.to_string())
            .fetch_optional(self.reader())
            .await?
            .ok_or(CoreError::NotFound)?;
        let rule = rule_from_row(&row)?;
        self.administer(scope, rule.tenant_id).await?;
        Ok(rule)
    }

    pub async fn create_automation_rule(
        &self,
        scope: AuthScope,
        tenant_id: TenantId,
        input: &RuleInput,
    ) -> Result<AutomationRule> {
        self.administer(scope, tenant_id).await?;
        self.check_rule(scope, tenant_id, input).await?;
        let id = AutomationRuleId::new();
        let now = Utc::now().to_rfc3339();
        // The limit is part of the insert, so two at once cannot pass it.
        let inserted = sqlx::query(
            "INSERT INTO automation_rules
             (id, organization_id, tenant_id, instance_id, name, enabled, conditions, actions,
              created_at, updated_at)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9
             WHERE (SELECT COUNT(*) FROM automation_rules WHERE tenant_id = ?3) < ?10",
        )
        .bind(id.to_string())
        .bind(scope.organization_id().to_string())
        .bind(tenant_id.to_string())
        .bind(input.instance_id.map(|id| id.to_string()))
        .bind(input.name.trim())
        .bind(input.enabled)
        .bind(to_json(&input.when)?)
        .bind(to_json(&input.then)?)
        .bind(&now)
        .bind(MAX_RULES)
        .execute(self.pool())
        .await?;
        if inserted.rows_affected() == 0 {
            return Err(CoreError::Conflict(format!(
                "a tenant can have {MAX_RULES} automations"
            )));
        }
        self.get_automation_rule(scope, id).await
    }

    pub async fn update_automation_rule(
        &self,
        scope: AuthScope,
        id: AutomationRuleId,
        input: &RuleInput,
    ) -> Result<AutomationRule> {
        let rule = self.get_automation_rule(scope, id).await?;
        self.check_rule(scope, rule.tenant_id, input).await?;
        sqlx::query(
            "UPDATE automation_rules
             SET instance_id = ?, name = ?, enabled = ?, conditions = ?, actions = ?,
                 updated_at = ?
             WHERE id = ?",
        )
        .bind(input.instance_id.map(|id| id.to_string()))
        .bind(input.name.trim())
        .bind(input.enabled)
        .bind(to_json(&input.when)?)
        .bind(to_json(&input.then)?)
        .bind(Utc::now().to_rfc3339())
        .bind(id.to_string())
        .execute(self.pool())
        .await?;
        self.get_automation_rule(scope, id).await
    }

    pub async fn delete_automation_rule(
        &self,
        scope: AuthScope,
        id: AutomationRuleId,
    ) -> Result<AutomationRule> {
        let rule = self.get_automation_rule(scope, id).await?;
        sqlx::query("DELETE FROM automation_rules WHERE id = ?")
            .bind(id.to_string())
            .execute(self.pool())
            .await?;
        Ok(rule)
    }

    async fn administer(&self, scope: AuthScope, tenant_id: TenantId) -> Result<()> {
        if !scope.can_administer() {
            return Err(CoreError::Forbidden);
        }
        self.get_tenant(scope, tenant_id).await?;
        Ok(())
    }

    /// Everything a rule names must belong to its own tenant.
    async fn check_rule(
        &self,
        scope: AuthScope,
        tenant_id: TenantId,
        input: &RuleInput,
    ) -> Result<()> {
        input.validate()?;
        if let Some(instance_id) = input.instance_id {
            if self.get_instance(scope, instance_id).await?.tenant_id != tenant_id {
                return Err(CoreError::Forbidden);
            }
        }
        for action in &input.then {
            let Action::Notify { subscription_id } = action else {
                continue;
            };
            let owned: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM webhook_subscriptions WHERE id = ? AND tenant_id = ?)",
            )
            .bind(subscription_id.to_string())
            .bind(tenant_id.to_string())
            .fetch_one(self.reader())
            .await?;
            if !owned {
                return invalid("notify needs a webhook subscription of this tenant");
            }
        }
        Ok(())
    }

    /// Run the rules on up to `limit` waiting messages, oldest first. Returns
    /// how many were taken off the queue. Run it from one place at a time.
    pub async fn run_automations(&self, limit: i64, now: DateTime<Utc>) -> Result<usize> {
        let rows = sqlx::query(
            "SELECT m.*, q.attempts FROM automation_queue q
             JOIN inbound_messages m ON m.id = q.message_id
             ORDER BY m.created_at, m.id LIMIT ?",
        )
        .bind(limit)
        .fetch_all(self.reader())
        .await?;
        let mut done = 0;
        for row in &rows {
            let message = inbound_from_row(row)?;
            let attempts: i64 = row.try_get("attempts")?;
            match self.run_rules(&message, now).await {
                Ok(()) => done += 1,
                // One bad message must not hold up the rest for ever.
                Err(err) if attempts + 1 >= MAX_ATTEMPTS => {
                    tracing::error!(message_id = %message.id, "automations gave up: {err}");
                    let mut tx = self.pool().begin().await?;
                    take(&mut tx, &message).await?;
                    let details = serde_json::json!({ "error": err.to_string() });
                    record(&mut tx, &message, None, "failed", details).await?;
                    tx.commit().await?;
                    done += 1;
                }
                Err(err) => {
                    tracing::warn!(message_id = %message.id, "automations failed: {err}");
                    sqlx::query(
                        "UPDATE automation_queue SET attempts = attempts + 1 WHERE message_id = ?",
                    )
                    .bind(message.id.to_string())
                    .execute(self.pool())
                    .await?;
                }
            }
        }
        Ok(done)
    }

    async fn run_rules(&self, message: &InboundMessage, now: DateTime<Utc>) -> Result<()> {
        let rows = sqlx::query(
            "SELECT * FROM automation_rules
             WHERE tenant_id = ?1 AND enabled = 1 AND (instance_id IS NULL OR instance_id = ?2)
             ORDER BY created_at, id",
        )
        .bind(message.tenant_id.to_string())
        .bind(message.instance_id.to_string())
        .fetch_all(self.reader())
        .await?;
        // Matching text happens before the write lock is taken.
        let mut matched = Vec::new();
        for row in &rows {
            let rule = rule_from_row(row)?;
            if rule.when.iter().all(|condition| condition.matches(message)) {
                matched.push(rule);
            }
        }

        let mut tx = self.pool().begin().await?;
        if !take(&mut tx, message).await? {
            return Ok(());
        }
        if matched
            .iter()
            .any(|rule| rule.when.contains(&Condition::FirstContact))
            && !is_first_contact(&mut tx, message).await?
        {
            matched.retain(|rule| !rule.when.contains(&Condition::FirstContact));
        }
        // Opt-outs come first, so no other rule answers a contact who left.
        matched.sort_by_key(|rule| !rule.then.contains(&Action::OptOut));
        let mut replied = false;
        for rule in &matched {
            for action in &rule.then {
                let outcome = match action {
                    Action::OptOut => opt_out(&mut tx, message, rule, now).await?,
                    Action::Note { text } => add_note(&mut tx, message, text, now).await?,
                    Action::Notify { subscription_id } => {
                        notify(&mut tx, message, rule, *subscription_id, now).await?
                    }
                    Action::Reply { .. } if replied => Err("another rule already replied"),
                    Action::Reply { text } => {
                        let outcome = reply(&mut tx, message, rule, text, now).await?;
                        replied = outcome.is_ok();
                        outcome
                    }
                };
                let (outcome, result) = match outcome {
                    Ok(result) => ("allowed", result),
                    Err(reason) => ("blocked", reason),
                };
                let details = serde_json::json!({ "action": action.kind(), "result": result });
                record(&mut tx, message, Some(rule), outcome, details).await?;
            }
            sqlx::query(
                "UPDATE automation_rules SET run_count = run_count + 1, last_run_at = ?
                 WHERE id = ?",
            )
            .bind(now.to_rfc3339())
            .bind(rule.id.to_string())
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}

/// What an action did, or why it did nothing.
type Outcome = std::result::Result<&'static str, &'static str>;

/// Take the message off the queue. False when something else already has.
async fn take(conn: &mut SqliteConnection, message: &InboundMessage) -> Result<bool> {
    let taken = sqlx::query("DELETE FROM automation_queue WHERE message_id = ?")
        .bind(message.id.to_string())
        .execute(conn)
        .await?;
    Ok(taken.rows_affected() == 1)
}

async fn is_first_contact(conn: &mut SqliteConnection, message: &InboundMessage) -> Result<bool> {
    let known: bool = sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM inbound_messages
             WHERE instance_id = ?1 AND chat_id = ?2 AND (created_at, id) < (?3, ?4))
         OR EXISTS (
             SELECT 1 FROM recipient_suppressions
             WHERE tenant_id = ?5 AND recipient = ?6 AND last_outbound_at IS NOT NULL)",
    )
    .bind(message.instance_id.to_string())
    .bind(&message.chat_id)
    .bind(message.created_at.to_rfc3339())
    .bind(message.id.to_string())
    .bind(message.tenant_id.to_string())
    .bind(recipient_key(&message.chat_id))
    .fetch_one(conn)
    .await?;
    Ok(!known)
}

async fn opt_out(
    conn: &mut SqliteConnection,
    message: &InboundMessage,
    rule: &AutomationRule,
    now: DateTime<Utc>,
) -> Result<Outcome> {
    sqlx::query(
        "INSERT INTO recipient_suppressions
         (tenant_id, recipient, opted_out, reason, created_at, updated_at)
         VALUES (?1, ?2, 1, ?3, ?4, ?4)
         ON CONFLICT (tenant_id, recipient) DO UPDATE SET
            opted_out = 1, reason = excluded.reason, updated_at = excluded.updated_at
         WHERE opted_out = 0",
    )
    .bind(message.tenant_id.to_string())
    .bind(recipient_key(&message.chat_id))
    .bind(format!("automation: {}", rule.name))
    .bind(now.to_rfc3339())
    .execute(conn)
    .await?;
    Ok(Ok("opted out"))
}

async fn add_note(
    conn: &mut SqliteConnection,
    message: &InboundMessage,
    text: &str,
    now: DateTime<Utc>,
) -> Result<Outcome> {
    // A line that is already there is not added again.
    let added = sqlx::query(
        "INSERT INTO contact_notes
         (id, organization_id, tenant_id, instance_id, contact_jid, notes, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT (tenant_id, instance_id, contact_jid) DO UPDATE SET
            notes = notes || char(10) || excluded.notes, updated_at = excluded.updated_at
         WHERE instr(char(10) || notes || char(10), char(10) || excluded.notes || char(10)) = 0",
    )
    .bind(ContactNoteId::new().to_string())
    .bind(message.organization_id.to_string())
    .bind(message.tenant_id.to_string())
    .bind(message.instance_id.to_string())
    .bind(&message.chat_id)
    .bind(text.trim())
    .bind(now.to_rfc3339())
    .execute(conn)
    .await?;
    Ok(if added.rows_affected() == 1 {
        Ok("noted")
    } else {
        Err("already noted")
    })
}

async fn notify(
    conn: &mut SqliteConnection,
    message: &InboundMessage,
    rule: &AutomationRule,
    subscription: WebhookSubscriptionId,
    now: DateTime<Utc>,
) -> Result<Outcome> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM webhook_subscriptions WHERE id = ? AND tenant_id = ?)",
    )
    .bind(subscription.to_string())
    .bind(message.tenant_id.to_string())
    .fetch_one(&mut *conn)
    .await?;
    if !exists {
        return Ok(Err("the subscription is gone"));
    }
    let delivery = WebhookDeliveryId::new();
    let mut event = message_event(message, "automation.matched");
    // The plain message event already uses the message id.
    event["id"] = delivery.to_string().into();
    event["message_id"] = message.id.to_string().into();
    event["rule_id"] = rule.id.to_string().into();
    event["rule_name"] = rule.name.clone().into();
    let subscription = subscription.to_string();
    let event = ("automation.matched", event.to_string());
    insert_delivery(conn, delivery, &subscription, message, &event, now).await?;
    Ok(Ok("queued"))
}

async fn reply(
    conn: &mut SqliteConnection,
    message: &InboundMessage,
    rule: &AutomationRule,
    text: &str,
    now: DateTime<Utc>,
) -> Result<Outcome> {
    let row = sqlx::query(
        "SELECT
            COALESCE((SELECT opted_out FROM recipient_suppressions
                WHERE tenant_id = ?1 AND recipient = ?2), 0) AS opted_out,
            (SELECT last_outbound_at FROM recipient_suppressions
                WHERE tenant_id = ?1 AND recipient = ?2) AS last_outbound,
            (SELECT MAX(created_at) FROM inbound_messages
                WHERE instance_id = ?3 AND chat_id = ?4 AND from_me = 1) AS last_own,
            (SELECT COUNT(*) FROM staged_sends
                WHERE instance_id = ?3 AND to_jid = ?4 AND automation_rule_id IS NOT NULL
                  AND created_at > ?5) AS today,
            EXISTS (SELECT 1 FROM staged_sends
                WHERE instance_id = ?3 AND to_jid = ?4 AND automation_rule_id IS NOT NULL
                  AND status IN ('draft', 'approved')) AS waiting,
            COALESCE((SELECT auto_send_policy FROM instance_auto_send_policies
                WHERE instance_id = ?3), 0) AS auto_send,
            (SELECT min_recipient_cooldown_secs FROM instance_rate_limits
                WHERE instance_id = ?3) AS cooldown,
            COALESCE((SELECT paused OR circuit_open FROM instance_rate_limits
                WHERE instance_id = ?3), 0) AS stopped",
    )
    .bind(message.tenant_id.to_string())
    .bind(recipient_key(&message.chat_id))
    .bind(message.instance_id.to_string())
    .bind(&message.chat_id)
    .bind((now - Duration::days(1)).to_rfc3339())
    .fetch_one(&mut *conn)
    .await?;
    if row.try_get::<bool, _>("opted_out")? {
        return Ok(Err("the contact opted out"));
    }
    if row.try_get::<bool, _>("waiting")? {
        return Ok(Err("an earlier automatic reply is still waiting"));
    }
    if row.try_get::<i64, _>("today")? >= MAX_REPLIES_A_DAY {
        return Ok(Err("too many automatic replies to this chat today"));
    }
    // Our last message counts whoever wrote it, so a rule stays out of a
    // conversation a person is having.
    let cooldown = row
        .try_get::<Option<i64>, _>("cooldown")?
        .unwrap_or(RateLimitDefaults::default().min_recipient_cooldown_secs);
    for column in ["last_outbound", "last_own"] {
        if let Some(last) = row.try_get::<Option<String>, _>(column)? {
            if now < parse_time(last)? + Duration::seconds(cooldown) {
                return Ok(Err("the contact is in cooldown"));
            }
        }
    }

    let fresh = (now - received_at(message)).num_seconds() <= FRESH_SECS;
    let send = row.try_get::<bool, _>("auto_send")? && !row.try_get::<bool, _>("stopped")? && fresh;
    let staged = StagedSend {
        id: StagedSendId::new(),
        organization_id: message.organization_id,
        tenant_id: message.tenant_id,
        instance_id: message.instance_id,
        to_jid: message.chat_id.clone(),
        body: text.trim().to_string(),
        status: if send {
            StagedSendStatus::Approved
        } else {
            StagedSendStatus::Draft
        },
        created_by_token_id: parse_id(WORKER_ACTOR_ID.to_string())?,
        created_at: now,
        updated_at: now,
        edit_note: None,
        error: None,
    };
    sqlx::query(
        "INSERT INTO staged_sends
         (id, organization_id, tenant_id, instance_id, to_jid, body, status,
          created_by_token_id, created_at, updated_at, automation_rule_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, ?10)",
    )
    .bind(staged.id.to_string())
    .bind(staged.organization_id.to_string())
    .bind(staged.tenant_id.to_string())
    .bind(staged.instance_id.to_string())
    .bind(&staged.to_jid)
    .bind(&staged.body)
    .bind(staged.status.as_str())
    .bind(staged.created_by_token_id.to_string())
    .bind(now.to_rfc3339())
    .bind(rule.id.to_string())
    .execute(&mut *conn)
    .await?;
    if send {
        queue_staged_send(conn, &staged).await?;
    }
    Ok(Ok(if send { "queued to send" } else { "drafted" }))
}

async fn record(
    conn: &mut SqliteConnection,
    message: &InboundMessage,
    rule: Option<&AutomationRule>,
    outcome: &str,
    mut details: serde_json::Value,
) -> Result<()> {
    details["instance_id"] = message.instance_id.to_string().into();
    details["message_id"] = message.id.to_string().into();
    details["chat_id"] = message.chat_id.clone().into();
    let entry = AuditLog {
        id: AuditLogId::new(),
        organization_id: message.organization_id,
        tenant_id: Some(message.tenant_id),
        actor_token_id: parse_id(WORKER_ACTOR_ID.to_string())?,
        action: "automation.run".into(),
        resource_type: "automation_rule".into(),
        resource_id: rule.map(|rule| rule.id.to_string()),
        details,
        outcome: outcome.into(),
        instance_id: Some(message.instance_id),
        created_at: Utc::now(),
    };
    let details = entry.details.to_string();
    apply_audit(conn, &entry, &details).await
}

fn to_json<T: Serialize>(value: &T) -> Result<String> {
    serde_json::to_string(value).map_err(|err| CoreError::Invalid(err.to_string()))
}

fn from_json<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T> {
    serde_json::from_str(raw).map_err(|err| CoreError::Invalid(format!("stored rule: {err}")))
}

fn rule_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<AutomationRule> {
    Ok(AutomationRule {
        id: parse_id(row.try_get::<String, _>("id")?)?,
        organization_id: parse_id(row.try_get::<String, _>("organization_id")?)?,
        tenant_id: parse_id(row.try_get::<String, _>("tenant_id")?)?,
        instance_id: row
            .try_get::<Option<String>, _>("instance_id")?
            .map(parse_id)
            .transpose()?,
        name: row.try_get("name")?,
        enabled: row.try_get("enabled")?,
        when: from_json(&row.try_get::<String, _>("conditions")?)?,
        then: from_json(&row.try_get::<String, _>("actions")?)?,
        run_count: row.try_get("run_count")?,
        last_run_at: row
            .try_get::<Option<String>, _>("last_run_at")?
            .map(parse_time)
            .transpose()?,
        created_at: parse_time(row.try_get::<String, _>("created_at")?)?,
        updated_at: parse_time(row.try_get::<String, _>("updated_at")?)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::InboundMessageId;
    use serde_json::json;

    fn message(text: &str, at: &str) -> InboundMessage {
        let at = parse_time(at.to_string()).unwrap();
        InboundMessage {
            id: InboundMessageId::new(),
            organization_id: OrganizationId::new(),
            tenant_id: TenantId::new(),
            instance_id: InstanceId::new(),
            provider_message_id: "m".into(),
            chat_id: "2348010000001@s.whatsapp.net".into(),
            from_me: false,
            push_name: None,
            text: Some(text.into()),
            kind: None,
            media: None,
            message_timestamp: Some(at.timestamp()),
            payload: serde_json::Value::Null,
            created_at: at,
        }
    }

    fn holds(condition: serde_json::Value, text: &str, at: &str) -> bool {
        let condition: Condition = serde_json::from_value(condition).unwrap();
        condition.matches(&message(text, at))
    }

    #[test]
    fn keywords_match_words_not_parts_of_words() {
        let at = "2026-12-29T10:00:00Z";
        let price = json!({ "type": "keyword", "words": ["price", "how much", "où"] });
        for text in [
            "Price?",
            "the PRICE please",
            "so how  much is it",
            "Où es-tu",
        ] {
            assert!(holds(price.clone(), text, at), "{text}");
        }
        for text in ["", "priceless", "how very much", "ou"] {
            assert!(!holds(price.clone(), text, at), "{text}");
        }
        let stop = json!({ "type": "keyword", "words": ["stop"], "whole_message": true });
        assert!(holds(stop.clone(), " STOP. ", at));
        assert!(!holds(stop, "don't stop", at));
        let regex = json!({ "type": "regex", "pattern": r"(?i)order\s+#?\d+" });
        assert!(holds(regex.clone(), "where is Order #12", at));
        assert!(!holds(regex, "order now", at));
    }

    #[test]
    fn out_of_hours_follows_the_timezone_and_the_day() {
        // 29 December 2026 is a Tuesday. Lagos is an hour ahead of UTC.
        let shop = json!({ "type": "out_of_hours", "open": 9, "close": 17,
            "timezone": "Africa/Lagos", "days": ["mon", "tue"] });
        for (at, closed) in [
            ("2026-12-29T07:59:59Z", true),
            ("2026-12-29T08:00:00Z", false),
            ("2026-12-29T15:59:59Z", false),
            ("2026-12-29T16:00:00Z", true),
            ("2026-12-30T10:00:00Z", true),
        ] {
            assert_eq!(holds(shop.clone(), "", at), closed, "{at}");
        }
        // A Tuesday night shift ends on Wednesday morning.
        let night = json!({ "type": "out_of_hours", "open": 20, "close": 4,
            "timezone": "UTC", "days": ["tue"] });
        for (at, closed) in [
            ("2026-12-29T21:00:00Z", false),
            ("2026-12-30T03:00:00Z", false),
            ("2026-12-30T04:00:00Z", true),
            ("2026-12-29T03:00:00Z", true),
            ("2026-12-30T21:00:00Z", true),
        ] {
            assert_eq!(holds(night.clone(), "", at), closed, "{at}");
        }
    }

    #[test]
    fn a_rule_that_could_not_work_is_refused() {
        let ok = json!({ "name": "n", "when": [{ "type": "first_contact" }],
            "then": [{ "type": "reply", "text": "hi" }] });
        let check = |rule: &serde_json::Value| {
            serde_json::from_value::<RuleInput>(rule.clone())
                .map_err(|err| CoreError::Invalid(err.to_string()))
                .and_then(|rule| rule.validate())
        };
        assert!(check(&ok).is_ok());
        for (field, bad) in [
            ("name", json!(" ")),
            ("when", json!([])),
            ("when", json!([{ "type": "keyword", "words": [] }])),
            ("when", json!([{ "type": "keyword", "words": ["?!"] }])),
            ("when", json!([{ "type": "regex", "pattern": "(" }])),
            (
                "when",
                json!([{ "type": "regex", "pattern": "(a{1000}){1000}" }]),
            ),
            (
                "when",
                json!([{ "type": "out_of_hours", "open": 9, "close": 9, "timezone": "UTC" }]),
            ),
            (
                "when",
                json!([{ "type": "out_of_hours", "open": 9, "close": 17, "timezone": "Mars" }]),
            ),
            ("then", json!([])),
            ("then", json!([{ "type": "reply", "text": "" }])),
            (
                "then",
                json!([{ "type": "opt_out" }, { "type": "reply", "text": "bye" }]),
            ),
        ] {
            let mut rule = ok.clone();
            rule[field] = bad.clone();
            assert!(check(&rule).is_err(), "{field}: {bad}");
        }
    }
}
