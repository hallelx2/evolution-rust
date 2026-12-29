use evolution_core::{AuthScope, EngineKind, Store};
use sqlx::Row;

#[tokio::test]
async fn fresh_sqlite_applies_timestamped_migrations_in_order() {
    let path = std::env::temp_dir().join(format!(
        "evolution-migrate-{}-{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let url = format!("sqlite:{}?mode=rwc", path.display());
    let store = Store::connect(&url).await.expect("fresh sqlite migrate");
    let rows = sqlx::query("SELECT version FROM _sqlx_migrations ORDER BY version")
        .fetch_all(store.pool())
        .await
        .unwrap();
    let versions: Vec<i64> = rows
        .iter()
        .map(|row| row.try_get::<i64, _>("version").unwrap())
        .collect();
    assert_eq!(
        versions,
        vec![
            20261226000001,
            20261226000002,
            20261226000003,
            20261226000004,
            20261226000005,
            20261226000006,
            20261229000007,
            20261229000008,
            20261229000009,
            20261229000010,
            20261229000011,
            20261229000012,
            20261229000013,
            20261229000014,
            20261229000015,
            20261229000016,
        ]
    );

    for table in [
        "organizations",
        "contact_notes",
        "campaigns",
        "inbound_messages",
    ] {
        let count: i64 = sqlx::query_scalar(&format!(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = '{table}'"
        ))
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert_eq!(count, 1, "missing table {table}");
    }

    let journal: String = sqlx::query_scalar("PRAGMA journal_mode")
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(journal.to_lowercase(), "wal");

    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(format!("{}-wal", path.display()));
    let _ = std::fs::remove_file(format!("{}-shm", path.display()));
}

#[tokio::test]
async fn revoked_tokens_leave_the_auth_cache_immediately() {
    let store = Store::connect_memory().await.unwrap();
    let org = store.insert_organization("Org").await.unwrap();
    let tenant = store.insert_tenant(org.id, "Tenant").await.unwrap();
    let issued = store
        .issue_token(AuthScope::Tenant {
            organization_id: org.id,
            tenant_id: tenant.id,
        })
        .await
        .unwrap();

    let first = store.resolve_bearer(&issued.raw_token).await.unwrap();
    let cached = store.resolve_bearer(&issued.raw_token).await.unwrap();
    assert_eq!(first.token_id, cached.token_id);

    store.revoke_token(issued.record.id).await.unwrap();
    let err = store.resolve_bearer(&issued.raw_token).await.unwrap_err();
    assert!(matches!(err, evolution_core::CoreError::Unauthorized));
}

#[tokio::test]
async fn rotated_webhook_secrets_leave_the_instance_cache_immediately() {
    let store = Store::connect_memory().await.unwrap();
    let org = store.insert_organization("Org").await.unwrap();
    let tenant = store.insert_tenant(org.id, "Tenant").await.unwrap();
    let instance = store
        .insert_instance(org.id, tenant.id, "Line", "line-a")
        .await
        .unwrap();
    store
        .set_webhook_secret(instance.id, "whsec_first")
        .await
        .unwrap();
    let first = store.webhook_instance_auth(instance.id).await.unwrap();
    assert_eq!(first.secret.as_deref(), Some("whsec_first"));
    let cached = store.webhook_instance_auth(instance.id).await.unwrap();
    assert_eq!(cached.secret.as_deref(), Some("whsec_first"));

    store
        .set_webhook_secret(instance.id, "whsec_second")
        .await
        .unwrap();
    let rotated = store.webhook_instance_auth(instance.id).await.unwrap();
    assert_eq!(rotated.secret.as_deref(), Some("whsec_second"));
}

#[tokio::test]
async fn database_with_a_shared_engine_name_still_opens_and_reports_it() {
    let store = Store::connect_memory().await.unwrap();
    let trigger = "DROP TRIGGER whatsapp_instances_engine_name_owner";
    sqlx::query(trigger).execute(store.pool()).await.unwrap();
    for name in ["Org A", "Org B"] {
        let org = store.insert_organization(name).await.unwrap();
        let tenant = store.insert_tenant(org.id, "Tenant").await.unwrap();
        store
            .insert_instance(org.id, tenant.id, "Line", "line-a")
            .await
            .unwrap();
    }
    sqlx::raw_sql(include_str!(
        "../migrations/20261229000010_engine_name_owner.sql"
    ))
    .execute(store.pool())
    .await
    .unwrap();
    assert_eq!(store.shared_engine_names().await.unwrap(), ["line-a"]);
}

#[tokio::test]
async fn an_opt_out_holds_however_the_number_was_written() {
    let store = Store::connect_memory().await.unwrap();
    let org = store.insert_organization("Org").await.unwrap();
    let tenant = store.insert_tenant(org.id, "Tenant").await.unwrap();
    // Rows as earlier versions wrote them.
    for (recipient, opted_out) in [
        ("+234 801-000-0001", 0),
        ("2348010000001@s.whatsapp.net", 1),
        ("2348010000002", 1),
        ("+2348010000002", 0),
        ("2348010000003", 0),
        ("120363@g.us", 1),
    ] {
        sqlx::query(
            "INSERT INTO recipient_suppressions
             (tenant_id, recipient, opted_out, reason, created_at, updated_at)
             VALUES (?, ?, ?, 'stop', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        )
        .bind(tenant.id.to_string())
        .bind(recipient)
        .bind(opted_out)
        .execute(store.pool())
        .await
        .unwrap();
    }
    let migration = include_str!("../migrations/20261229000012_recipient_numbers.sql");
    let mut one = store.pool().acquire().await.unwrap();
    sqlx::raw_sql(migration).execute(&mut *one).await.unwrap();
    drop(one);

    let rows: Vec<String> =
        sqlx::query_scalar("SELECT recipient FROM recipient_suppressions ORDER BY recipient")
            .fetch_all(store.pool())
            .await
            .unwrap();
    let numbers = [
        "120363@g.us",
        "2348010000001",
        "2348010000002",
        "2348010000003",
    ];
    assert_eq!(rows, numbers);
    for (recipient, opted_out) in [
        ("+234 801 000 0001", true),
        ("2348010000001@s.whatsapp.net", true),
        ("(234) 801.000.0002", true),
        ("2348010000003", false),
        ("120363@g.us", true),
    ] {
        let found = store.recipient_is_opted_out(tenant.id, recipient).await;
        assert_eq!(found.unwrap(), opted_out, "{recipient}");
    }
}

/// Old databases hold jobs, and replies approved when approving sent nothing.
#[tokio::test]
async fn upgrading_keeps_jobs_and_does_not_send_old_approvals() {
    let store = Store::connect_memory().await.unwrap();
    let org = store.insert_organization("Org").await.unwrap();
    let tenant = store.insert_tenant(org.id, "Tenant").await.unwrap();
    let line = store.insert_instance(org.id, tenant.id, "a", "a").await;
    let line = line.unwrap();
    let scope = AuthScope::Tenant {
        organization_id: org.id,
        tenant_id: tenant.id,
    };
    // Back to the tables as they were.
    let mut one = store.pool().acquire().await.unwrap();
    sqlx::raw_sql("DROP TABLE outbound_jobs; DROP TABLE staged_sends;")
        .execute(&mut *one)
        .await
        .unwrap();
    let fleet = include_str!("../migrations/20261226000006_fleet_ui_controls.sql");
    let outreach = include_str!("../migrations/20261226000003_outreach_calendar.sql");
    let due = include_str!("../migrations/20261229000007_outbound_due.sql");
    for (source, table) in [
        (fleet, "CREATE TABLE staged_sends_new"),
        (outreach, "CREATE TABLE outbound_jobs"),
    ] {
        let from = source.find(table).unwrap();
        let sql = &source[from..=from + source[from..].find(");").unwrap() + 1];
        sqlx::raw_sql(sql).execute(&mut *one).await.unwrap();
    }
    let seed = format!(
        "ALTER TABLE staged_sends_new RENAME TO staged_sends;
         ALTER TABLE outbound_jobs ADD COLUMN not_before TEXT;
         ALTER TABLE outbound_jobs ADD COLUMN step_index INTEGER NOT NULL DEFAULT 0;
         ALTER TABLE outbound_jobs ADD COLUMN delay_secs INTEGER NOT NULL DEFAULT 0;
         INSERT INTO campaigns (id, organization_id, tenant_id, instance_id, name, status,
             created_at, updated_at)
         VALUES ('{id}', '{org}', '{tenant}', '{line}', 'c', 'sending', '{at}', '{at}');
         INSERT INTO outbound_jobs (id, organization_id, tenant_id, instance_id, campaign_id,
             step_id, recipient, body, idempotency_key, status, created_at, updated_at, step_index)
         VALUES ('{id}', '{org}', '{tenant}', '{line}', '{id}', 's', '234801', 'hi', 'k',
             'pending', '{at}', '{at}', 2);
         INSERT INTO staged_sends (id, organization_id, tenant_id, instance_id, to_jid, body,
             status, created_by_token_id, created_at, updated_at)
         VALUES ('{id}', '{org}', '{tenant}', '{line}', '234802', 'old', 'approved', '{id}',
             '{at}', '{at}');",
        id = line.id,
        org = org.id,
        tenant = tenant.id,
        line = line.id,
        at = "2026-01-01T00:00:00+00:00",
    );
    assert!(
        due.contains("delay_secs INTEGER"),
        "the columns added above"
    );
    sqlx::raw_sql(&seed).execute(&mut *one).await.unwrap();
    let migration = include_str!("../migrations/20261229000013_staged_send_jobs.sql");
    sqlx::raw_sql(migration).execute(&mut *one).await.unwrap();
    sqlx::raw_sql("DROP TABLE automation_queue; DROP TABLE automation_rules;")
        .execute(&mut *one)
        .await
        .unwrap();
    let next = include_str!("../migrations/20261229000014_automations.sql");
    sqlx::raw_sql(next).execute(&mut *one).await.unwrap();
    drop(one);

    let kept = store.list_staged_sends(scope, None).await.unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].body, "old");
    let jobs = store.list_claimable_jobs(10, chrono::Utc::now()).await;
    let jobs = jobs.unwrap();
    assert_eq!(jobs.len(), 1, "only the campaign's own job");
    assert_eq!(jobs[0].recipient, "234801");
    assert!(jobs[0].campaign_id.is_some());
}

#[tokio::test]
async fn numbers_follow_the_engine_the_server_starts_with() {
    let store = Store::connect_memory().await.unwrap();
    let org = store.insert_organization("Acme").await.unwrap();
    let tenant = store.insert_tenant(org.id, "Sales").await.unwrap();
    for (name, kind) in [
        ("a", EngineKind::Evolution),
        ("b", EngineKind::WhatsappRust),
    ] {
        store
            .insert_instance_with_kind(org.id, tenant.id, name, name, kind)
            .await
            .unwrap();
    }
    store
        .record_engine_kind(EngineKind::WhatsappRust)
        .await
        .unwrap();
    let kinds: Vec<_> = store
        .list_instances_unscoped()
        .await
        .unwrap()
        .into_iter()
        .map(|instance| instance.engine_kind)
        .collect();
    assert_eq!(kinds, ["whatsapp-rust", "whatsapp-rust"]);
}

#[tokio::test]
async fn upgrading_keeps_the_limits_a_number_already_had() {
    let pool = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
    let mut one = pool.acquire().await.unwrap();
    sqlx::raw_sql(
        "CREATE TABLE instance_rate_limits (
             instance_id TEXT PRIMARY KEY NOT NULL,
             daily_cap INTEGER NOT NULL,
             warmup_started_at TEXT NOT NULL);
         INSERT INTO instance_rate_limits VALUES ('a', 200, '2026-12-29T00:00:00+00:00');",
    )
    .execute(&mut *one)
    .await
    .unwrap();
    let migration = include_str!("../migrations/20261229000016_optional_limits.sql");
    sqlx::raw_sql(migration).execute(&mut *one).await.unwrap();
    sqlx::raw_sql("INSERT INTO instance_rate_limits (instance_id) VALUES ('b')")
        .execute(&mut *one)
        .await
        .unwrap();
    let rows: Vec<(String, Option<i64>, Option<String>)> = sqlx::query_as(
        "SELECT instance_id, daily_cap, warmup_started_at
         FROM instance_rate_limits ORDER BY instance_id",
    )
    .fetch_all(&mut *one)
    .await
    .unwrap();
    let day = "2026-12-29T00:00:00+00:00".to_string();
    assert_eq!(
        rows,
        [("a".into(), Some(200), Some(day)), ("b".into(), None, None)]
    );
}
