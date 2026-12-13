//! Bounded schema and integrity checks for Ana's live and snapshot databases.
//! Only the test fixtures can opt into creating a missing database; the server
//! opens the validated descriptor-rooted location in database.rs.

use crate::platform::schema_identity::{
    schema_fingerprint as fingerprint_rows, schema_identity_from_metadata_rows,
    validate_product_metadata_columns, validate_product_metadata_ddl,
};
use sqlx::{Executor, Row, Sqlite, SqliteConnection, SqlitePool};
#[cfg(test)]
use std::{io, path::PathBuf};
use thiserror::Error;

#[cfg(test)]
mod blocking;
#[cfg(test)]
pub use blocking::block_on_sqlite_connection;
mod native_limits;
pub use native_limits::{
    ConnectionLimitError, ConnectionLimits, EffectiveConnectionLimits, apply_connection_limits,
};
mod native_security;
pub use native_security::{ConnectionSecurityError, enable_defensive};
#[cfg(test)]
mod trusted_ddl;
#[cfg(test)]
pub use trusted_ddl::{DdlFingerprintError, fingerprint_trusted_ddl};

#[cfg(target_os = "linux")]
mod validation_snapshot;
#[cfg(target_os = "linux")]
pub use validation_snapshot::{
    SnapshotError, SnapshotLimits, ValidationSnapshot, ValidationSnapshotPool,
    open_validation_snapshot, open_validation_snapshot_with_connection_limits,
};

pub use crate::platform::schema_identity::{
    Error as SchemaIdentityError, IdentityField, PRODUCT_METADATA_DDL, ProductMetadataColumn,
    ProductMetadataRow, SCHEMA_FINGERPRINT_ALGORITHM_VERSION, SchemaIdentity, SchemaRow,
};

#[cfg(test)]
mod fixture;
#[cfg(test)]
pub use fixture::*;

/// Maximum fingerprinted schema objects; an excess is rejected in full.
pub const MAX_SCHEMA_OBJECTS: usize = 1024;
/// Maximum aggregate UTF-8 bytes in the four fingerprinted fields.
pub const MAX_SCHEMA_BYTES: usize = 4 * 1024 * 1024;
/// Maximum retained foreign-key violation evidence, independent of row count.
pub const MAX_FOREIGN_KEY_EVIDENCE: usize = 32;

/// Require the complete integrity-check result to be the single value `ok`.
pub async fn integrity_check(pool: &SqlitePool) -> Result<(), Error> {
    let messages: Vec<String> = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_all(pool)
        .await?;
    if messages.len() != 1 || !messages[0].eq_ignore_ascii_case("ok") {
        return Err(Error::IntegrityCheckFailed { messages });
    }
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ForeignKeyViolation {
    pub table: String,
    pub row_id: Option<i64>,
    pub parent: String,
    pub foreign_key_index: i64,
}

/// Require `PRAGMA foreign_key_check` to return no violations.
///
/// Failure retains at most the first 32 violations as evidence. It never treats
/// a partial evidence collection as a successful integrity check.
pub async fn foreign_key_check(pool: &SqlitePool) -> Result<(), Error> {
    let violations =
        sqlx::query("SELECT \"table\", rowid, parent, fkid FROM pragma_foreign_key_check LIMIT 32")
            .fetch_all(pool)
            .await?
            .into_iter()
            .map(|row| {
                Ok(ForeignKeyViolation {
                    table: row.try_get(0)?,
                    row_id: row.try_get(1)?,
                    parent: row.try_get(2)?,
                    foreign_key_index: row.try_get(3)?,
                })
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()?;
    if !violations.is_empty() {
        return Err(Error::ForeignKeyViolations { violations });
    }
    Ok(())
}

/// Truncate-checkpoint the WAL and reject both busy and incomplete results.
pub async fn checkpoint(pool: &SqlitePool) -> Result<(), Error> {
    let result: (i64, i64, i64) = sqlx::query_as("PRAGMA wal_checkpoint(TRUNCATE)")
        .fetch_one(pool)
        .await?;
    validate_checkpoint_result(result)
}

fn validate_checkpoint_result(
    (busy, log_frames, checkpointed_frames): (i64, i64, i64),
) -> Result<(), Error> {
    if busy != 0 {
        return Err(Error::CheckpointBusy {
            log_frames,
            checkpointed_frames,
        });
    }
    if log_frames != checkpointed_frames {
        return Err(Error::CheckpointIncomplete {
            log_frames,
            checkpointed_frames,
        });
    }
    Ok(())
}

/// Read the canonically filtered and ordered rows using any SQLx SQLite
/// executor, including a pool, connection or transaction connection.
///
/// At most 1024 objects / 4 MiB of UTF-8 fields are accepted. The SQL projection
/// suppresses all text before transfer to the driver when either bound is
/// exceeded. No fingerprint is computed from a truncated subset. This bounds
/// the returned data, not SQLite's native schema loading or total process heap.
pub async fn schema_rows<'executor, E>(executor: E) -> Result<Vec<SchemaRow>, Error>
where
    E: Executor<'executor, Database = Sqlite>,
{
    // Keep the version-1 filter, raw SQL bytes and BINARY ordering unchanged.
    // LIMIT 1025 proves an object excess without transferring an unbounded
    // result; window totals gate every text field before SQLx allocates it.
    let rows = sqlx::query(
        "WITH bounded AS (\
           SELECT type, name, tbl_name, COALESCE(sql, '') AS sql \
           FROM sqlite_schema \
           WHERE name NOT GLOB 'sqlite_*' AND name <> 'product_metadata' \
           ORDER BY type, name, tbl_name LIMIT 1025\
         ), charged AS (\
           SELECT *, COUNT(*) OVER () AS object_count, \
             SUM(length(CAST(type AS BLOB)) + length(CAST(name AS BLOB)) + \
                 length(CAST(tbl_name AS BLOB)) + length(CAST(sql AS BLOB))) \
               OVER () AS total_bytes FROM bounded\
         ) SELECT \
           CASE WHEN object_count <= 1024 AND total_bytes <= 4194304 THEN type END, \
           CASE WHEN object_count <= 1024 AND total_bytes <= 4194304 THEN name END, \
           CASE WHEN object_count <= 1024 AND total_bytes <= 4194304 THEN tbl_name END, \
           CASE WHEN object_count <= 1024 AND total_bytes <= 4194304 THEN sql END, \
           object_count, total_bytes FROM charged ORDER BY type, name, tbl_name",
    )
    .fetch_all(executor)
    .await?;
    if let Some(row) = rows.first()
        && (row.try_get::<i64, _>(4)? > MAX_SCHEMA_OBJECTS as i64
            || row.try_get::<i64, _>(5)? > MAX_SCHEMA_BYTES as i64)
    {
        return Err(Error::SchemaBudgetExceeded);
    }
    let rows = rows
        .into_iter()
        .map(|row| {
            Ok(SchemaRow::new(
                row.try_get::<String, _>(0)?,
                row.try_get::<String, _>(1)?,
                row.try_get::<String, _>(2)?,
                row.try_get::<String, _>(3)?,
            ))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok(rows)
}

/// Calculate the canonical schema fingerprint using an arbitrary SQLx SQLite
/// executor. The pure algorithm lives in `platform::schema_identity`.
pub async fn schema_fingerprint<'executor, E>(executor: E) -> Result<String, Error>
where
    E: Executor<'executor, Database = Sqlite>,
{
    Ok(fingerprint_rows(&schema_rows(executor).await?)?)
}

/// Validate the metadata table and return an identity only after its declared
/// fingerprint has been verified against the actual schema.
pub async fn read_schema_identity(
    connection: &mut SqliteConnection,
) -> Result<SchemaIdentity, Error> {
    validate_metadata_table(connection).await?;
    let metadata_rows = read_metadata_rows(connection).await?;
    let identity = schema_identity_from_metadata_rows(&metadata_rows)?;
    let actual_fingerprint = schema_fingerprint(&mut *connection).await?;
    identity.verify_fingerprint(&actual_fingerprint)?;
    Ok(identity)
}

/// Validate an identity against exact compiled current values.
pub async fn require_current_schema(
    connection: &mut SqliteConnection,
    expected: &SchemaIdentity,
) -> Result<SchemaIdentity, Error> {
    let actual = read_schema_identity(connection).await?;
    actual.require_exact(expected)?;
    Ok(actual)
}

#[cfg(test)]
/// Pool convenience wrapper around [`read_schema_identity`].
pub async fn read_pool_schema_identity(pool: &SqlitePool) -> Result<SchemaIdentity, Error> {
    let mut connection = pool.acquire().await?;
    read_schema_identity(&mut connection).await
}

#[cfg(test)]
/// Pool convenience wrapper around [`require_current_schema`].
pub async fn require_pool_current_schema(
    pool: &SqlitePool,
    expected: &SchemaIdentity,
) -> Result<SchemaIdentity, Error> {
    let mut connection = pool.acquire().await?;
    require_current_schema(&mut connection, expected).await
}

async fn validate_metadata_table(connection: &mut SqliteConnection) -> Result<(), Error> {
    let ddl: Option<String> = sqlx::query_scalar(
        "SELECT sql FROM sqlite_schema WHERE type='table' AND name='product_metadata'",
    )
    .fetch_optional(&mut *connection)
    .await?;
    let ddl = ddl.ok_or(Error::ProductMetadataTableMissing)?;
    validate_product_metadata_ddl(&ddl)?;

    let columns = sqlx::query(
        "SELECT cid, name, type, \"notnull\", dflt_value, pk \
         FROM pragma_table_info('product_metadata') ORDER BY cid",
    )
    .fetch_all(&mut *connection)
    .await?
    .into_iter()
    .map(|row| {
        Ok(ProductMetadataColumn {
            cid: row.try_get(0)?,
            name: row.try_get(1)?,
            declared_type: row.try_get(2)?,
            not_null: row.try_get(3)?,
            default_sql: row.try_get(4)?,
            primary_key_position: row.try_get(5)?,
        })
    })
    .collect::<Result<Vec<_>, sqlx::Error>>()?;
    validate_product_metadata_columns(&columns)?;
    Ok(())
}

async fn read_metadata_rows(
    connection: &mut SqliteConnection,
) -> Result<Vec<ProductMetadataRow>, Error> {
    let rows = sqlx::query(
        "SELECT typeof(singleton), singleton, typeof(application), application, \
                typeof(application_version), application_version, \
                typeof(schema_revision), schema_revision, \
                typeof(schema_sha256), schema_sha256 \
         FROM product_metadata ORDER BY singleton LIMIT 2",
    )
    .fetch_all(connection)
    .await?;

    let mut metadata = Vec::with_capacity(rows.len());
    for row in rows {
        for (field, index, expected) in [
            ("singleton", 0, "integer"),
            ("application", 2, "text"),
            ("application_version", 4, "text"),
            ("schema_revision", 6, "integer"),
            ("schema_sha256", 8, "text"),
        ] {
            let actual: String = row.try_get(index)?;
            if actual != expected {
                return Err(Error::ProductMetadataStorageClass {
                    field,
                    expected,
                    actual,
                });
            }
        }
        metadata.push(ProductMetadataRow {
            singleton: row.try_get(1)?,
            application: row.try_get(3)?,
            application_version: row.try_get(5)?,
            schema_revision: row.try_get(7)?,
            schema_sha256: row.try_get(9)?,
        });
    }
    Ok(metadata)
}

#[derive(Debug, Error)]
pub enum Error {
    #[cfg(test)]
    #[error(transparent)]
    InvalidPoolOptions(#[from] PoolOptionsError),
    #[cfg(test)]
    #[error("SQLite database does not exist: {path}", path = .path.display())]
    DatabaseDoesNotExist { path: PathBuf },
    #[cfg(test)]
    #[error("cannot inspect SQLite database {path}: {source}", path = .path.display())]
    InspectDatabase { path: PathBuf, source: io::Error },
    #[error("SQLite operation failed: {0}")]
    Sqlx(#[from] sqlx::Error),
    #[error(transparent)]
    ConnectionLimits(#[from] ConnectionLimitError),
    #[error("SQLite integrity check failed: {messages:?}")]
    IntegrityCheckFailed { messages: Vec<String> },
    #[error("SQLite foreign-key check found violations: {violations:?}")]
    ForeignKeyViolations {
        violations: Vec<ForeignKeyViolation>,
    },
    #[error(
        "SQLite WAL checkpoint is busy ({checkpointed_frames}/{log_frames} frames checkpointed)"
    )]
    CheckpointBusy {
        log_frames: i64,
        checkpointed_frames: i64,
    },
    #[error(
        "SQLite WAL checkpoint was incomplete ({checkpointed_frames}/{log_frames} frames checkpointed)"
    )]
    CheckpointIncomplete {
        log_frames: i64,
        checkpointed_frames: i64,
    },
    #[error("database has no product_metadata table")]
    ProductMetadataTableMissing,
    #[error("SQLite schema exceeds the supported object or byte budget")]
    SchemaBudgetExceeded,
    #[error("product_metadata {field} must use SQLite storage class {expected}, found {actual}")]
    ProductMetadataStorageClass {
        field: &'static str,
        expected: &'static str,
        actual: String,
    },
    #[error(transparent)]
    SchemaIdentity(#[from] SchemaIdentityError),
}

#[cfg(test)]
mod tests;
