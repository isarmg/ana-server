//! Current Ana Server database platform metadata and validation.

mod definition;
pub use definition::*;

use sqlx::{Row, SqliteConnection, SqlitePool};
use thiserror::Error;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlatformMetadata {
    pub platform_generation: u32,
    pub platform_schema_revision: u32,
    pub profile: String,
    pub created_at_micros: u64,
}

async fn read_platform_metadata(pool: &SqlitePool) -> Result<PlatformMetadata, Error> {
    validate_platform_table(pool).await?;
    let rows = sqlx::query(PLATFORM_METADATA_READ_SQL)
        .fetch_all(pool)
        .await?;
    if rows.len() != 1 {
        return Err(Error::PlatformMetadataRowCount { actual: rows.len() });
    }
    let row = &rows[0];
    for (field, index, expected) in [
        ("singleton", 0, "integer"),
        ("platform_generation", 2, "integer"),
        ("platform_schema_revision", 4, "integer"),
        ("profile", 6, "text"),
        ("created_at_micros", 8, "integer"),
    ] {
        let actual: String = row.try_get(index)?;
        if actual != expected {
            return Err(Error::PlatformMetadataStorageClass {
                field,
                expected,
                actual,
            });
        }
    }
    let singleton: i64 = row.try_get(1)?;
    if singleton != 1 {
        return Err(Error::InvalidPlatformSingleton { actual: singleton });
    }
    Ok(PlatformMetadata {
        platform_generation: positive_u32("platform_generation", row.try_get(3)?)?,
        platform_schema_revision: positive_u32("platform_schema_revision", row.try_get(5)?)?,
        profile: row.try_get(7)?,
        created_at_micros: nonnegative_u64("created_at_micros", row.try_get(9)?)?,
    })
}

/// Inserts the current platform metadata row while installing the schema.
pub async fn initialize_current_platform_metadata(
    connection: &mut SqliteConnection,
    profile: &str,
    created_at_micros: u64,
) -> Result<PlatformMetadata, Error> {
    require_supported_profile(profile)?;
    let created_at_micros = i64::try_from(created_at_micros)
        .map_err(|_| Error::PlatformTimestampOutOfRange { created_at_micros })?;
    sqlx::query(PLATFORM_METADATA_INSERT_SQL)
        .bind(i64::from(PLATFORM_GENERATION))
        .bind(i64::from(PLATFORM_SCHEMA_REVISION))
        .bind(profile)
        .bind(created_at_micros)
        .execute(connection)
        .await?;
    Ok(PlatformMetadata {
        platform_generation: PLATFORM_GENERATION,
        platform_schema_revision: PLATFORM_SCHEMA_REVISION,
        profile: profile.to_owned(),
        created_at_micros: u64::try_from(created_at_micros)
            .expect("validated platform timestamp is non-negative"),
    })
}

/// Reads and verifies the exact current platform metadata contract expected by
/// a product profile.
pub async fn require_current_platform_metadata(
    pool: &SqlitePool,
    expected_profile: &str,
) -> Result<PlatformMetadata, Error> {
    require_supported_profile(expected_profile)?;
    let metadata = read_platform_metadata(pool).await?;
    require_current_platform(&metadata, expected_profile)?;
    Ok(metadata)
}

async fn validate_platform_table(pool: &SqlitePool) -> Result<(), Error> {
    let ddl: Option<String> = sqlx::query_scalar(
        "SELECT sql FROM sqlite_schema WHERE type='table' AND name='_common_platform_metadata'",
    )
    .fetch_optional(pool)
    .await?;
    let ddl = ddl.ok_or(Error::PlatformMetadataTableMissing)?;
    if normalize_sql(&ddl) != normalize_sql(PLATFORM_METADATA_DDL) {
        return Err(Error::PlatformMetadataDdlMismatch);
    }
    Ok(())
}

fn normalize_sql(sql: &str) -> String {
    sql.chars()
        .filter(|character| !character.is_ascii_whitespace() && *character != ';')
        .flat_map(char::to_lowercase)
        .collect()
}

fn require_current_platform(
    metadata: &PlatformMetadata,
    expected_profile: &str,
) -> Result<(), Error> {
    if metadata.platform_generation != PLATFORM_GENERATION {
        return Err(Error::PlatformGenerationMismatch {
            expected: PLATFORM_GENERATION,
            actual: metadata.platform_generation,
        });
    }
    if metadata.platform_schema_revision != PLATFORM_SCHEMA_REVISION {
        return Err(Error::PlatformSchemaRevisionMismatch {
            expected: PLATFORM_SCHEMA_REVISION,
            actual: metadata.platform_schema_revision,
        });
    }
    if metadata.profile != expected_profile {
        return Err(Error::PlatformProfileMismatch {
            expected: expected_profile.to_owned(),
            actual: metadata.profile.clone(),
        });
    }
    Ok(())
}

fn require_supported_profile(profile: &str) -> Result<(), Error> {
    if profile != "server-control-plane" {
        return Err(Error::UnsupportedProfile {
            actual: profile.to_owned(),
        });
    }
    Ok(())
}

fn positive_u32(field: &'static str, value: i64) -> Result<u32, Error> {
    let value = u32::try_from(value).map_err(|_| Error::InvalidPlatformInteger { field, value })?;
    if value == 0 {
        Err(Error::InvalidPlatformInteger {
            field,
            value: i64::from(value),
        })
    } else {
        Ok(value)
    }
}

fn nonnegative_u64(field: &'static str, value: i64) -> Result<u64, Error> {
    u64::try_from(value).map_err(|_| Error::InvalidPlatformInteger { field, value })
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("platform database requires profile server-control-plane, found {actual}")]
    UnsupportedProfile { actual: String },
    #[error("platform metadata table is missing")]
    PlatformMetadataTableMissing,
    #[error("platform metadata DDL differs from the current schema")]
    PlatformMetadataDdlMismatch,
    #[error("platform metadata must contain exactly one row, found {actual}")]
    PlatformMetadataRowCount { actual: usize },
    #[error("platform metadata singleton must be 1, found {actual}")]
    InvalidPlatformSingleton { actual: i64 },
    #[error("platform metadata {field} must use storage class {expected}, found {actual}")]
    PlatformMetadataStorageClass {
        field: &'static str,
        expected: &'static str,
        actual: String,
    },
    #[error("platform metadata {field} has invalid integer {value}")]
    InvalidPlatformInteger { field: &'static str, value: i64 },
    #[error("platform metadata timestamp {created_at_micros} exceeds SQLite INTEGER")]
    PlatformTimestampOutOfRange { created_at_micros: u64 },
    #[error("platform generation must be {expected}, found {actual}")]
    PlatformGenerationMismatch { expected: u32, actual: u32 },
    #[error("platform schema revision must be {expected}, found {actual}")]
    PlatformSchemaRevisionMismatch { expected: u32, actual: u32 },
    #[error("platform profile must be {expected}, found {actual}")]
    PlatformProfileMismatch { expected: String, actual: String },
    #[error("SQLite platform query failed: {0}")]
    Sqlx(#[from] sqlx::Error),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn initializes_and_validates_current_platform_metadata()
    -> Result<(), Box<dyn std::error::Error>> {
        let pool = SqlitePool::connect("sqlite::memory:").await?;
        sqlx::raw_sql(PLATFORM_METADATA_DDL).execute(&pool).await?;
        let mut connection = pool.acquire().await?;
        let initialized =
            initialize_current_platform_metadata(&mut connection, "server-control-plane", 42)
                .await?;
        assert_eq!(initialized.created_at_micros, 42);
        drop(connection);
        assert_eq!(
            require_current_platform_metadata(&pool, "server-control-plane").await?,
            initialized
        );
        let mut connection = pool.acquire().await?;
        assert!(matches!(
            initialize_current_platform_metadata(&mut connection, "server-control-plane", 43,)
                .await,
            Err(Error::Sqlx(_))
        ));
        assert!(matches!(
            require_current_platform_metadata(&pool, "server-filesystem").await,
            Err(Error::UnsupportedProfile { .. })
        ));
        Ok(())
    }
}
