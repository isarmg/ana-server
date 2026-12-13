use super::*;
use crate::platform::admin_core;
use sqlx::{Executor, Row, SqliteConnection};

async fn execute(
    connection: &mut SqliteConnection,
    descriptors: &Value,
    schema: &SchemaIdentity,
    hash: &str,
    now: i64,
) -> Result<(), sqlx::Error> {
    for descriptor in descriptors.as_array().unwrap() {
        // Statements are generated from the owned SQL constants above;
        // every candidate credential and identity is separately bound.
        let mut query = sqlx::query(sqlx::AssertSqlSafe(descriptor["sql"].as_str().unwrap()));
        // A fresh event identity belongs to each statement, rather than being
        // reused across the password and session revocation audit events.
        let event_id = admin_auth::random_token().unwrap();
        for item in descriptor["parameters"].as_array().unwrap() {
            let value = match item["source"].as_str().unwrap() {
                "username" => json!("admin@example.test"),
                "password_hash" => json!(hash),
                "administrator_id" => json!("c3RhYmxlLWFkbWluaXN0cmF0b3I"),
                "event_id" => json!(event_id),
                "now_micros" => json!(now),
                "username_sha256" => {
                    query = query.bind(Sha256::digest(b"admin@example.test").to_vec());
                    continue;
                }
                "literal" => item["value"].clone(),
                "schema.application" => json!(schema.application),
                "schema.application_version" => json!(schema.application_version),
                "schema.schema_revision" => json!(schema.schema_revision),
                "schema.schema_sha256" => json!(schema.schema_sha256),
                other => panic!("unexpected exported source {other}"),
            };
            query = match item["type"].as_str().unwrap() {
                "text" => query.bind(value.as_str().unwrap().to_owned()),
                "integer" => query.bind(value.as_i64().unwrap()),
                "boolean" => query.bind(value.as_bool().unwrap()),
                "null" => query.bind(Option::<String>::None),
                other => panic!("unexpected exported type {other}"),
            };
        }
        let changes = query.execute(&mut *connection).await?.rows_affected();
        if let Some(expected) = descriptor["expected_changes"].as_u64() {
            assert_eq!(changes, expected);
        }
    }
    Ok(())
}

#[tokio::test]
async fn generated_statements_initialize_reset_revoke_and_preserve_identity_atomically() {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    let mut connection = pool.acquire().await.unwrap();
    sqlx::raw_sql(include_str!(
        "../../../../schema/generated/current_schema.sql"
    ))
    .execute(&mut *connection)
    .await
    .unwrap();
    let revision = "a".repeat(40);
    let release = Release::new(&revision, "1.0.0").unwrap();
    let exported_schema = release.schema;
    assert_eq!(
        crate::platform::sqlite::schema_fingerprint(&mut *connection)
            .await
            .unwrap(),
        exported_schema.schema_sha256
    );
    let schema = exported_schema.clone();
    let material = json!({"database":database()});
    assert!(
        material["database"]["initialize"][0]["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .all(|parameter| parameter["value"].is_null())
    );
    let original_password = "original-fixture-password";
    let original_hash = admin_auth::hash_password(original_password).unwrap();
    connection.execute("BEGIN IMMEDIATE").await.unwrap();
    execute(
        &mut connection,
        &material["database"]["initialize"],
        &exported_schema,
        &original_hash,
        10,
    )
    .await
    .unwrap();
    connection.execute("COMMIT").await.unwrap();
    let actual = crate::platform::sqlite::read_schema_identity(&mut connection)
        .await
        .unwrap();
    actual.require_exact(&schema).unwrap();
    drop(connection);
    let service = admin_core::AdministratorService::new(
        admin_sqlite::SqliteAdministratorStore::new(pool.clone()),
    );
    let session = service
        .login(
            "admin@example.test",
            original_password,
            &admin_core::LoginContext {
                request_id: None,
                now_micros: 20,
            },
        )
        .await
        .unwrap();
    let mut connection = pool.acquire().await.unwrap();
    let replacement = admin_auth::hash_password("replacement-fixture-password").unwrap();
    // A failing audit statement must permit the caller to roll back every
    // earlier password/session mutation in the exported transaction.
    let mut invalid = material["database"]["reset_administrator"].clone();
    invalid[2]["sql"] = json!("INSERT INTO absent_audit_table(value) VALUES(?)");
    connection.execute("BEGIN IMMEDIATE").await.unwrap();
    assert!(
        execute(
            &mut connection,
            &invalid,
            &exported_schema,
            &replacement,
            30
        )
        .await
        .is_err()
    );
    connection.execute("ROLLBACK").await.unwrap();
    let stored: String = sqlx::query_scalar("SELECT password_hash FROM _common_administrators")
        .fetch_one(&mut *connection)
        .await
        .unwrap();
    assert_eq!(stored, original_hash);
    connection.execute("BEGIN IMMEDIATE").await.unwrap();
    execute(
        &mut connection,
        &material["database"]["reset_administrator"],
        &exported_schema,
        &replacement,
        30,
    )
    .await
    .unwrap();
    connection.execute("COMMIT").await.unwrap();
    let row = sqlx::query(admin_sqlite::ADMINISTRATORS_QUERY_SQL)
        .fetch_one(&mut *connection)
        .await
        .unwrap();
    assert_eq!(
        row.get::<String, _>("administrator_id"),
        "c3RhYmxlLWFkbWluaXN0cmF0b3I"
    );
    assert_eq!(row.get::<i64, _>("session_version"), 2);
    assert!(admin_auth::verify_password(
        "replacement-fixture-password",
        &row.get::<String, _>("password_hash")
    ));
    let count:i64=sqlx::query_scalar("SELECT COUNT(*) FROM _common_security_audit_events WHERE action IN ('administrator.password_changed','administrator.sessions_revoked')").fetch_one(&mut *connection).await.unwrap();
    assert_eq!(count, 2);
    drop(connection);
    assert!(
        service
            .authenticate_session(&session.session_token, 31)
            .await
            .is_err()
    );
    pool.close().await;
}

#[test]
fn state_receipt_matches_original_ana_schema_and_binary_framing() {
    let release = Release::new("84e730f84e8f365aafbeee744d37d06fd7e09b01", "2.0.5").unwrap();
    assert_eq!(
        release.identity.state_contract_sha256,
        "5981357b10849f911124a530330686d13d02199be656c08e3256cc93ef9218d9"
    );
    assert_eq!(
        release.identity.state_contract_sha256,
        hex::encode(Sha256::digest(&release.state))
    );
    assert_eq!(release.schema.schema_revision, 2);
    assert_eq!(
        release.schema.schema_sha256,
        "9a57cc9986209933f7df109d8077907dab5d34e8c9d99e635a07e1f1d8805e89"
    );
    assert!(Release::new("unbound", "2.0.5").is_err());
    assert!(Release::new(&"A".repeat(40), "2.0.5").is_err());
    assert!(Release::new(&"a".repeat(40), "").is_err());
    let metadata = definitions().unwrap();
    let policy = credentials(&metadata["administrator"]);
    assert_eq!(
        policy["policy_revision"],
        crate::admin_policy::POLICY_REVISION
    );
    assert_eq!(
        policy["argon2"]["memory_kib"],
        admin_auth::ARGON2_MEMORY_KIB
    );
}
