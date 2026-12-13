//! Exact data consumed by the offline Ana lifecycle. This module runs in
//! build.rs and in the real-SQLite contract tests, never in the HTTP service.
use crate::{
    admin_policy as policy, database_definition as db,
    platform::{
        admin_auth, admin_sqlite, platform_db,
        schema_identity::{self, SchemaIdentity},
    },
};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const SERVER_TARGET: &str = "x86_64-unknown-linux-gnu";

#[derive(Serialize)]
pub struct ReleaseIdentity<'a> {
    product: &'static str,
    version: &'a str,
    pub source_revision: &'a str,
    target: &'static str,
    state_contract_sha256: String,
}

pub struct Release<'a> {
    pub identity: ReleaseIdentity<'a>,
    pub schema: SchemaIdentity,
    pub state: Vec<u8>,
}

impl<'a> Release<'a> {
    pub fn new(revision: &'a str, version: &'a str) -> anyhow::Result<Self> {
        anyhow::ensure!(
            revision.len() == 40
                && revision
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
            "unbound source revision"
        );
        anyhow::ensure!(
            (1..=128).contains(&version.len())
                && version
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b':')),
            "invalid release version"
        );
        let schema = SchemaIdentity::new(
            db::APPLICATION,
            db::SCHEMA_APPLICATION_VERSION,
            db::SCHEMA_REVISION.try_into()?,
            db::SCHEMA_SHA256,
        )?;
        anyhow::ensure!(
            schema.schema_revision <= 9_007_199_254_740_991,
            "schema revision exceeds the JSON integer limit"
        );

        // Field order is part of the state receipt hash. These are the only
        // state resources Ana installs, not an open list of plugins.
        #[derive(Serialize)]
        struct State<'a> {
            contract_version: u8,
            application: &'static str,
            application_version: &'a str,
            source_revision: &'a str,
            schema: Value,
            maintenance_locks: [&'static str; 1],
            resources: [Resource; 3],
            external_requirements: [(); 0],
            companion_contracts: [(); 0],
        }
        #[derive(Serialize)]
        struct Resource {
            name: &'static str,
            kind: &'static str,
            required: bool,
        }
        let resource = |name, kind| Resource {
            name,
            kind,
            required: true,
        };
        let state = serde_json::to_vec(&State {
            contract_version: 1,
            application: db::APPLICATION,
            application_version: version,
            source_revision: revision,
            schema: json!({"revision":schema.schema_revision,"sha256":schema.schema_sha256}),
            maintenance_locks: [".state-instance.lock"],
            resources: [
                resource("state", "data-tree"),
                resource("media", "data-tree"),
                resource("config", "configuration"),
            ],
            external_requirements: [],
            companion_contracts: [],
        })?;
        let identity = ReleaseIdentity {
            product: db::APPLICATION,
            version,
            source_revision: revision,
            target: SERVER_TARGET,
            state_contract_sha256: hex::encode(Sha256::digest(&state)),
        };
        Ok(Self {
            identity,
            schema,
            state,
        })
    }
}

pub fn definitions() -> Result<Value, admin_auth::Error> {
    Ok(json!({
        "administrator":admin_sqlite::installation_contract()?,
        "platform":{
            "generation":platform_db::PLATFORM_GENERATION,
            "schema_revision":platform_db::PLATFORM_SCHEMA_REVISION,
            "ddl":platform_db::PLATFORM_METADATA_DDL,
            "insert_sql":platform_db::PLATFORM_METADATA_INSERT_SQL,
            "check_sql":platform_db::PLATFORM_METADATA_CHECK_SQL
        }
    }))
}

/// Only bind a short, fixed set of inputs. Runtime values are never
/// interpolated into SQL; the lifecycle runs each group in one transaction.
pub fn database() -> Value {
    use policy::SecurityAction::*;
    let arg = |source, kind| json!({"source":source,"value":null,"type":kind});
    let text = |source| arg(source, "text");
    let literal = |value: Value, kind| json!({"source":"literal","value":value,"type":kind});
    let null = literal(Value::Null, "null");
    let number = |n| literal(json!(n), "integer");
    let now = arg("now_micros", "integer");
    let statement = |sql, parameters: Vec<Value>, expected: Option<u64>| {
        assert_eq!(
            str::matches(sql, '?').count(),
            parameters.len(),
            "installation SQL binding count"
        );
        json!({"sql":sql,"parameters":parameters,"expected_changes":expected})
    };
    let audit = |action: policy::SecurityAction| {
        statement(
            admin_sqlite::SECURITY_AUDIT_INSERT_SQL,
            vec![
                text("event_id"),
                literal(json!(action.as_str()), "text"),
                literal(json!(policy::AuditOutcome::Success.as_str()), "text"),
                null.clone(),
                arg("username_sha256", "blob"),
                null.clone(),
                literal(json!("{}"), "text"),
                now.clone(),
            ],
            Some(1),
        )
    };
    let profile = vec![
        number(platform_db::PLATFORM_GENERATION),
        number(platform_db::PLATFORM_SCHEMA_REVISION),
        literal(json!("server-control-plane"), "text"),
    ];
    let mut with_time = profile.clone();
    with_time.push(now.clone());
    let initialize = [
        statement(
            schema_identity::PRODUCT_METADATA_INSERT_SQL,
            vec![
                text("schema.application"),
                text("schema.application_version"),
                arg("schema.schema_revision", "integer"),
                text("schema.schema_sha256"),
            ],
            Some(1),
        ),
        statement(
            platform_db::PLATFORM_METADATA_INSERT_SQL,
            with_time,
            Some(1),
        ),
        statement(
            admin_sqlite::ADMINISTRATOR_INSERT_SQL,
            vec![
                text("administrator_id"),
                text("username"),
                text("password_hash"),
                literal(json!(true), "boolean"),
                number(1),
                now.clone(),
                now.clone(),
                null.clone(),
            ],
            Some(1),
        ),
        audit(AdministratorCreated),
    ];
    let reset = [
        statement(
            admin_sqlite::ADMINISTRATOR_PASSWORD_RESET_SQL,
            vec![text("password_hash"), now.clone(), text("administrator_id")],
            Some(1),
        ),
        statement(
            admin_sqlite::ADMINISTRATOR_SESSIONS_REVOKE_SQL,
            vec![now.clone(), text("administrator_id")],
            None,
        ),
        audit(AdministratorPasswordChanged),
        audit(AdministratorSessionsRevoked),
    ];
    json!({
        "fingerprint_algorithm":"sqlite-schema-v1",
        "initialize":initialize,"reset_administrator":reset,
        "checks":[{"name":"current-platform-metadata","sql":platform_db::PLATFORM_METADATA_CHECK_SQL,"parameters":profile,"expect":"true"}]
    })
}

pub fn credentials(definition: &Value) -> Value {
    const MAXIMUM_SESSION_CHECK_ROWS: usize = 2_000_000;
    let vectors = &definition["credential_validation_vectors"];
    let mut cases = Vec::new();
    for vector in vectors["username"]
        .as_array()
        .expect("owned vectors are arrays")
    {
        let username = vector["input"].as_str().expect("owned username vector");
        let password = "contract-fixture-password";
        let normalized = admin_auth::require_canonical_administrator_username(username)
            .is_ok()
            .then_some(username);
        cases.push(json!({"name":format!("username-{}", cases.len()),"username":username,"password":password,"normalized_username":normalized,"valid":normalized.is_some()}));
    }
    for vector in vectors["password"]
        .as_array()
        .expect("owned vectors are arrays")
    {
        cases.push(json!({"name":format!("password-{}", cases.len()),"username":"admin@example.test","password":vector["input"],"normalized_username":"admin@example.test","valid":vector["valid"]}));
    }
    let policy = &definition["credential_policy"];
    json!({
        "policy_revision": policy::POLICY_REVISION,
        "username": {"normalization":policy["username"]["candidate_normalization"],"minimum_bytes":policy["username"]["min_bytes"],"maximum_bytes":policy["username"]["max_bytes"],"pattern":admin_auth::ADMINISTRATOR_USERNAME_PATTERN,"reject_ascii_control":true},
        "password": {"minimum_bytes":policy["password"]["min_bytes"],"maximum_bytes":policy["password"]["max_bytes"],"encoding":policy["password"]["encoding"]},
        "argon2": {"algorithm":policy["password_hash"]["algorithm"],"version":policy["password_hash"]["version"],"memory_kib":policy["password_hash"]["memory_kib"],"iterations":policy["password_hash"]["iterations"],"parallelism":policy["password_hash"]["parallelism"],"output_bytes":policy["password_hash"]["output_bytes"],"salt_bytes":policy["password_hash"]["salt_bytes"]},
        "administrator_query":admin_sqlite::ADMINISTRATORS_QUERY_SQL,
        "session_query":admin_sqlite::ADMIN_SESSIONS_QUERY_SQL,
        "session_digest_bytes":policy::DIGEST_BYTES,
        "maximum_session_rows":MAXIMUM_SESSION_CHECK_ROWS,
        "administrator_id_format":"base64url-no-pad",
        "identifier_max_bytes":policy::IDENTIFIER_MAX_BYTES,
        "identifier_random_bytes":admin_auth::SESSION_TOKEN_BYTES,
        "cases":cases
    })
}

#[cfg(test)]
#[path = "installation_plan/tests.rs"]
mod tests;
