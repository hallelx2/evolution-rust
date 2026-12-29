use evolution_core::{AuthScope, Store};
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
