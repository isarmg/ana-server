//! Offline verification uses only the Ana release stamp and a stopped SQLite
//! snapshot. No server sources, migration code or online connection pool.
use crate::identity::SchemaIdentity;
use anyhow::{Context, ensure};
use futures_util::TryStreamExt;
use sha2::{Digest, Sha256};
use sqlx::{Row, SqliteConnection};

const STAMP_DDL: &str = "CREATE TABLE product_metadata(
    singleton INTEGER PRIMARY KEY NOT NULL CHECK(singleton=1),
    application TEXT NOT NULL,
    application_version TEXT NOT NULL,
    schema_revision INTEGER NOT NULL,
    schema_sha256 TEXT NOT NULL
)";

#[allow(unsafe_code)]
pub(super) async fn secure(connection: &mut SqliteConnection) -> anyhow::Result<()> {
    let mut handle = connection.lock_handle().await?;
    for operation in [1_i32, -1_i32] {
        let mut active = 0_i32;
        // SAFETY: SQLx exclusively owns the live handle throughout this block.
        // SQLite's defensive option takes two C arguments: int and int*. The
        // pointer is live only for this call. Set once, then independently read.
        let result = unsafe {
            libsqlite3_sys::sqlite3_db_config(
                handle.as_raw_handle().as_ptr(),
                libsqlite3_sys::SQLITE_DBCONFIG_DEFENSIVE,
                operation,
                &raw mut active,
            )
        };
        ensure!(
            result == libsqlite3_sys::SQLITE_OK && active == 1,
            "offline SQLite defensive mode unavailable"
        );
    }
    Ok(())
}

fn canonical_sql(ddl: &str) -> impl Iterator<Item = u8> + '_ {
    ddl.bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .map(|b| b.to_ascii_lowercase())
}

async fn check_stamp(db: &mut SqliteConnection, expected: &SchemaIdentity) -> anyhow::Result<()> {
    expected.validate()?;
    let ddl: String = sqlx::query_scalar(
        "SELECT sql FROM main.sqlite_schema WHERE type='table' AND name='product_metadata'
         AND length(CAST(sql AS BLOB)) <= 4096",
    )
    .fetch_optional(&mut *db)
    .await?
    .context("Ana metadata table missing or oversized")?;
    ensure!(
        canonical_sql(&ddl).eq(canonical_sql(STAMP_DDL)),
        "Ana metadata declaration changed"
    );
    let columns = sqlx::query(
        "SELECT cid, name, upper(type), [notnull], dflt_value, pk FROM pragma_table_info('product_metadata') ORDER BY cid LIMIT 6")
        .fetch_all(&mut *db).await?;
    let layout = [
        ("singleton", "INTEGER"),
        ("application", "TEXT"),
        ("application_version", "TEXT"),
        ("schema_revision", "INTEGER"),
        ("schema_sha256", "TEXT"),
    ];
    ensure!(
        columns.len() == layout.len(),
        "Ana metadata column count changed"
    );
    for (index, (name, kind)) in layout.into_iter().enumerate() {
        let field = &columns[index];
        ensure!(
            field.try_get::<i64, _>(0)? == index as i64
                && field.try_get::<&str, _>(1)? == name
                && field.try_get::<&str, _>(2)? == kind
                && field.try_get::<i64, _>(3)? == 1
                && field.try_get::<Option<String>, _>(4)?.is_none()
                && field.try_get::<i64, _>(5)? == i64::from(index == 0),
            "Ana metadata column shape changed"
        );
    }
    // Do not transfer unbounded metadata text from an existing database.
    let rows = sqlx::query_scalar::<_, i64>(
        "SELECT (typeof(singleton)='integer' AND singleton=1
            AND typeof(application)='text' AND application=? COLLATE BINARY
            AND typeof(application_version)='text' AND application_version=? COLLATE BINARY
            AND typeof(schema_revision)='integer' AND schema_revision=?
            AND typeof(schema_sha256)='text' AND schema_sha256=? COLLATE BINARY)
         FROM main.product_metadata LIMIT 2",
    )
    .bind(&expected.application)
    .bind(&expected.application_version)
    .bind(i64::try_from(expected.schema_revision)?)
    .bind(&expected.schema_sha256)
    .fetch_all(db)
    .await?;
    ensure!(
        rows == [1],
        "stopped database does not have the exact single Ana schema stamp"
    );
    Ok(())
}

#[derive(Default)]
struct Fingerprint {
    hash: Sha256,
    previous: Option<[String; 3]>,
}

impl Fingerprint {
    fn record(&mut self, columns: [&str; 4]) -> anyhow::Result<()> {
        let [kind, name, table, _] = columns;
        let key = [kind, name, table];
        ensure!(
            !name.starts_with("sqlite_")
                && name != "product_metadata"
                && self
                    .previous
                    .as_ref()
                    .is_none_or(|last| last.each_ref().map(String::as_str) < key),
            "invalid Ana schema ordering"
        );
        for text in columns {
            self.hash.update(u64::try_from(text.len())?.to_be_bytes());
            self.hash.update(text.as_bytes());
        }
        self.previous = Some(key.map(str::to_owned));
        Ok(())
    }
    fn digest(self) -> String {
        self.hash
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}

async fn read_fingerprint(db: &mut SqliteConnection) -> anyhow::Result<String> {
    // Limit both object count and charged bytes before any SQL text crosses
    // into Rust. The budget row remains visible even when no objects exist.
    let mut rows = sqlx::query(
        "WITH objects AS MATERIALIZED (
           SELECT type, name, tbl_name, coalesce(sql,'') AS ddl FROM main.sqlite_schema
           WHERE name NOT GLOB 'sqlite_*' AND name != 'product_metadata' LIMIT 1025
         ), budget AS (
           SELECT count(*) <= 1024 AND coalesce(sum(
             length(CAST(type AS BLOB))+length(CAST(name AS BLOB))+
             length(CAST(tbl_name AS BLOB))+length(CAST(ddl AS BLOB))),0) <= 4194304 AS ok
           FROM objects
         )
         SELECT ok, type, name, tbl_name, ddl FROM budget LEFT JOIN objects ON ok
         ORDER BY type COLLATE BINARY, name COLLATE BINARY, tbl_name COLLATE BINARY",
    )
    .fetch(db);
    let mut schema = Fingerprint::default();
    while let Some(row) = rows.try_next().await? {
        ensure!(
            row.try_get::<i64, _>(0)? == 1,
            "Ana schema exceeds the object or byte bound"
        );
        if let Some(kind) = row.try_get::<Option<&str>, _>(1)? {
            schema.record([kind, row.try_get(2)?, row.try_get(3)?, row.try_get(4)?])?;
        }
    }
    Ok(schema.digest())
}

pub(super) async fn verify(
    db: &mut SqliteConnection,
    expected: &SchemaIdentity,
) -> anyhow::Result<()> {
    check_stamp(db, expected).await?;
    ensure!(
        read_fingerprint(db).await? == expected.schema_sha256,
        "Ana schema fingerprint differs from the release"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::Connection;

    #[test]
    fn v1_framing_matches_the_wire_format_and_rejects_duplicate_keys() {
        let mut hash = Fingerprint::default();
        hash.record(["table", "a", "a", "CREATE TABLE a(x)"])
            .unwrap();
        hash.record(["trigger", "触发", "a", ""]).unwrap();
        assert!(hash.record(["trigger", "触发", "a", "different"]).is_err());
        assert!(hash.record(["index", "earlier", "a", ""]).is_err());
        assert!(hash.record(["view", "sqlite_master", "a", ""]).is_err());
        assert_eq!(
            hash.digest(),
            "c51a04c9248c03f8637dadfa8aafad30bd3f233b474f464f807892071c010049"
        );
    }

    #[tokio::test]
    async fn offline_stamp_and_live_ddl_must_both_match() -> anyhow::Result<()> {
        let mut db = SqliteConnection::connect("sqlite::memory:").await?;
        secure(&mut db).await?;
        secure(&mut db).await?;
        sqlx::query("CREATE TABLE items(value INTEGER NOT NULL)")
            .execute(&mut db)
            .await?;
        let stamp = SchemaIdentity {
            application: "ana-server".into(),
            application_version: "v1".into(),
            schema_revision: 2,
            schema_sha256: read_fingerprint(&mut db).await?,
        };
        assert!(verify(&mut db, &stamp).await.is_err());
        sqlx::query(STAMP_DDL).execute(&mut db).await?;
        sqlx::query("INSERT INTO product_metadata VALUES(1,'ana-server','v1',2,?)")
            .bind(&stamp.schema_sha256)
            .execute(&mut db)
            .await?;
        verify(&mut db, &stamp).await?;
        sqlx::query("PRAGMA writable_schema=ON")
            .execute(&mut db)
            .await?;
        assert!(
            sqlx::query("UPDATE sqlite_schema SET sql=NULL WHERE name='items'")
                .execute(&mut db)
                .await
                .is_err()
        );
        sqlx::query("INSERT INTO items VALUES (7)")
            .execute(&mut db)
            .await?;
        verify(&mut db, &stamp).await?;
        let mut wrong = stamp.clone();
        wrong.schema_revision += 1;
        assert!(verify(&mut db, &wrong).await.is_err());
        sqlx::query("CREATE INDEX added ON items(value)")
            .execute(&mut db)
            .await?;
        assert!(verify(&mut db, &stamp).await.is_err());
        sqlx::query("DROP INDEX added").execute(&mut db).await?;
        sqlx::query("UPDATE product_metadata SET schema_sha256='invalid'")
            .execute(&mut db)
            .await?;
        assert!(verify(&mut db, &stamp).await.is_err());
        sqlx::query("DROP TABLE product_metadata")
            .execute(&mut db)
            .await?;
        sqlx::query("CREATE TABLE product_metadata(singleton INTEGER)")
            .execute(&mut db)
            .await?;
        assert!(verify(&mut db, &stamp).await.is_err());
        Ok(())
    }
}
