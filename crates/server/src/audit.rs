use uuid::Uuid;

use crate::{auth::AuthContext, error::AppError};

pub async fn record_in_transaction(
    transaction: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    auth: &AuthContext,
    action: &str,
    entity_kind: Option<&str>,
    entity_id: Option<Uuid>,
) -> Result<(), AppError> {
    record_event(
        transaction,
        auth.account_id,
        (&auth.actor_kind, Some(auth.actor_id)),
        action,
        (entity_kind, entity_id),
    )
    .await
}

pub(crate) async fn record_administrator_action(
    transaction: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    account_id: Uuid,
    action: &str,
    entity: (&str, Uuid),
) -> Result<(), AppError> {
    record_event(
        transaction,
        account_id,
        ("administrator", None),
        action,
        (Some(entity.0), Some(entity.1)),
    )
    .await
}

pub(crate) async fn record_event(
    transaction: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    account_id: Uuid,
    actor: (&str, Option<Uuid>),
    action: &str,
    entity: (Option<&str>, Option<Uuid>),
) -> Result<(), AppError> {
    sqlx::query(
        r#"
        INSERT INTO audit_events(
            account_id, actor_kind, actor_id, action, entity_kind, entity_id, occurred_at
        )
        VALUES (?, ?, ?, ?, ?, ?, datetime('now'))
        "#,
    )
    .bind(account_id)
    .bind(actor.0)
    .bind(actor.1)
    .bind(action)
    .bind(entity.0)
    .bind(entity.1)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

pub async fn record_change(
    transaction: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    account_id: Uuid,
    entity_kind: &str,
    entity_id: Uuid,
    operation: &str,
) -> Result<(), AppError> {
    sqlx::query(
        r#"
        INSERT INTO account_changes(
            account_id, entity_kind, entity_id, operation, changed_at
        )
        VALUES (?, ?, ?, ?, datetime('now'))
        "#,
    )
    .bind(account_id)
    .bind(entity_kind)
    .bind(entity_id)
    .bind(operation)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}
