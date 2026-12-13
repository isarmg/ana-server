//! The single control-plane record for the deployed Ana schema.
//! The caller has already verified the exact schema (including this table's
//! DDL) in this read transaction. Use the same predicate as installation.
mod definition;
pub use definition::*;

use sqlx::SqliteConnection;

pub const PROFILE: &str = "server-control-plane";

pub(crate) async fn require_current(connection: &mut SqliteConnection) -> Result<(), Error> {
    let valid = sqlx::query_scalar::<_, bool>(PLATFORM_METADATA_CHECK_SQL)
        .bind(i64::from(PLATFORM_GENERATION))
        .bind(i64::from(PLATFORM_SCHEMA_REVISION))
        .bind(PROFILE)
        .fetch_one(connection)
        .await?;
    if !valid {
        return Err(Error::InvalidMetadata);
    }
    Ok(())
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("expected one current Ana server-control-plane metadata record")]
    InvalidMetadata,
    #[error("cannot validate Ana control-plane metadata")]
    Sqlx(#[from] sqlx::Error),
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::Connection;

    #[tokio::test]
    async fn only_one_current_ana_record_is_accepted() -> Result<(), Error> {
        let mut db = SqliteConnection::connect("sqlite::memory:").await?;
        sqlx::raw_sql(PLATFORM_METADATA_DDL)
            .execute(&mut db)
            .await?;
        assert!(matches!(
            require_current(&mut db).await,
            Err(Error::InvalidMetadata)
        ));
        sqlx::query(PLATFORM_METADATA_INSERT_SQL)
            .bind(i64::from(PLATFORM_GENERATION))
            .bind(i64::from(PLATFORM_SCHEMA_REVISION))
            .bind(PROFILE)
            .bind(42_i64)
            .execute(&mut db)
            .await?;
        require_current(&mut db).await?;
        for sql in [
            "UPDATE _common_platform_metadata SET platform_schema_revision=2",
            "UPDATE _common_platform_metadata SET created_at_micros=1.5",
            "UPDATE _common_platform_metadata SET profile='another-platform'",
        ] {
            let mut change = db.begin().await?;
            sqlx::query(sql).execute(&mut *change).await?;
            assert!(matches!(
                require_current(&mut change).await,
                Err(Error::InvalidMetadata)
            ));
            change.rollback().await?;
        }
        require_current(&mut db).await
    }
}
