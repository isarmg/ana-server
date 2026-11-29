use axum::{Json, extract::State, http::StatusCode};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use uuid::Uuid;

use crate::{error::AppError, platform::server_http::ContractQuery, routes::AppState};

use super::MAX_JSON_INTEGER;

#[derive(Debug, Serialize)]
pub(crate) struct AdminLog {
    sequence: i64,
    action: String,
    entity_id: String,
    occurred_at: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LogsQuery {
    date: Option<String>,
    start_date: Option<String>,
    end_date: Option<String>,
    cursor: Option<String>,
    instance_id: Option<Uuid>,
}

#[derive(Debug, Serialize)]
pub(crate) struct AdminLogs {
    date: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    end_date: Option<String>,
    instance_id: Option<Uuid>,
    logs: Vec<AdminLog>,
    previous_cursor: Option<String>,
    next_cursor: Option<String>,
}

fn valid_calendar_date(date: &str) -> bool {
    let bytes = date.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| index == 4 || index == 7 || byte.is_ascii_digit())
    {
        return false;
    }
    let year = date[..4].parse::<u32>().unwrap_or(0);
    let month = date[5..7].parse::<u32>().unwrap_or(0);
    let day = date[8..10].parse::<u32>().unwrap_or(0);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    year > 0 && (1..=days).contains(&day)
}

// A cursor belongs to a specific date and instance scope. The sequence is the
// stable order even when many events have the same second-resolution timestamp.
#[derive(Clone, Copy)]
enum LogDirection {
    Older,
    Newer,
}

fn log_cursor(date: &str, instance_id: Option<Uuid>, direction: &str, sequence: i64) -> String {
    let scope = instance_id.map_or_else(|| "all".to_owned(), |id| id.to_string());
    format!("{date}:{scope}:{direction}:{sequence}")
}

fn parse_log_cursor(
    value: &str,
    date: &str,
    instance_id: Option<Uuid>,
) -> Result<(LogDirection, i64), AppError> {
    let invalid = || AppError::bad_request("cursor is invalid for the selected date and instance");
    if value.len() > 96 {
        return Err(invalid());
    }
    let parts: Vec<_> = value.split(':').collect();
    if parts.len() != 4 || parts[0] != date {
        return Err(invalid());
    }
    let scope = instance_id.map_or_else(|| "all".to_owned(), |id| id.to_string());
    if parts[1] != scope {
        return Err(invalid());
    }
    let direction = match parts[2] {
        "older" => LogDirection::Older,
        "newer" => LogDirection::Newer,
        _ => return Err(invalid()),
    };
    let sequence = parts[3].parse::<i64>().map_err(|_| invalid())?;
    if !(1..=MAX_JSON_INTEGER).contains(&sequence) || sequence.to_string() != parts[3] {
        return Err(invalid());
    }
    Ok((direction, sequence))
}

// Administrator actions identify their device entity; client actions identify
// their authenticated device or its API key. Account ownership alone does not
// prove which instance performed an action.
const LOG_INSTANCE_PREDICATE: &str = "(?3 IS NULL OR \
    (entity_kind = 'device' AND entity_id = ?3) OR \
    (actor_kind = 'device' AND actor_id = ?3) OR \
    (actor_kind = 'api_key' AND actor_id IN (SELECT id FROM api_keys WHERE device_id = ?3)))";

fn select_log_range(query: &LogsQuery) -> Result<Option<(&str, &str)>, AppError> {
    let (start, end) = match (&query.date, &query.start_date, &query.end_date) {
        (None, None, None) => return Ok(None),
        (Some(date), None, None) => (date.as_str(), date.as_str()),
        (None, Some(start), Some(end)) => (start.as_str(), end.as_str()),
        _ => {
            return Err(AppError::bad_request(
                "provide date or both start_date and end_date",
            ));
        }
    };
    if !valid_calendar_date(start) || !valid_calendar_date(end) {
        return Err(AppError::bad_request("dates must be valid YYYY-MM-DD"));
    }
    if start > end {
        return Err(AppError::bad_request(
            "end_date must not precede start_date",
        ));
    }
    Ok(Some((start, end)))
}

pub(crate) async fn logs(
    State(state): State<AppState>,
    ContractQuery(query): ContractQuery<LogsQuery>,
) -> Result<Json<AdminLogs>, AppError> {
    let explicit = query.date.is_some() || query.start_date.is_some() || query.end_date.is_some();
    if query.cursor.is_some() && !explicit {
        return Err(AppError::bad_request(
            "cursor requires an explicit date range",
        ));
    }
    let selected = select_log_range(&query)?;
    let (date, end_date) = match selected {
        Some((start, end)) => (start.to_owned(), end.to_owned()),
        None => {
            let today: String = sqlx::query_scalar("SELECT date('now')")
                .fetch_one(&state.pool)
                .await?;
            (today.clone(), today)
        }
    };
    let range_scope = if date == end_date {
        date.clone()
    } else {
        format!("{date}/{end_date}")
    };
    let cursor = query
        .cursor
        .as_deref()
        .map(|value| parse_log_cursor(value, &range_scope, query.instance_id))
        .transpose()?;
    // Calendar dates are UTC; each included day spans exactly 24 hours.
    let (start_utc, end_utc): (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT datetime(?1 || ' 00:00:00'), \
                datetime(date(?2, '+1 day') || ' 00:00:00')",
    )
    .bind(&date)
    .bind(&end_date)
    .fetch_one(&state.pool)
    .await?;
    let (Some(start_utc), Some(end_utc)) = (start_utc, end_utc) else {
        return Err(AppError::bad_request("date is outside the supported range"));
    };
    let (sequence_predicate, order, anchor) = match cursor {
        None => ("", "DESC", None),
        Some((LogDirection::Older, sequence)) => ("AND sequence < ?4", "DESC", Some(sequence)),
        Some((LogDirection::Newer, sequence)) => ("AND sequence > ?4", "ASC", Some(sequence)),
    };
    // Only internal literals are interpolated. All request values are bound.
    let sql = format!(
        r#"
        SELECT sequence, action,
               CASE
                 WHEN entity_id IS NULL THEN ''
                 WHEN typeof(entity_id) = 'blob' AND length(entity_id) = 16 THEN
                   lower(substr(hex(entity_id), 1, 8) || '-' ||
                         substr(hex(entity_id), 9, 4) || '-' ||
                         substr(hex(entity_id), 13, 4) || '-' ||
                         substr(hex(entity_id), 17, 4) || '-' ||
                         substr(hex(entity_id), 21, 12))
                 ELSE CAST(entity_id AS TEXT)
               END AS entity_id,
               strftime('%Y-%m-%dT%H:%M:%SZ', occurred_at) AS occurred_at
        FROM audit_events
        WHERE occurred_at >= ?1 AND occurred_at < ?2 AND {LOG_INSTANCE_PREDICATE}
        {sequence_predicate} ORDER BY sequence {order} LIMIT 50
        "#
    );
    let mut statement = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(&start_utc)
        .bind(&end_utc)
        .bind(query.instance_id);
    if let Some(anchor) = anchor {
        statement = statement.bind(anchor);
    }
    let rows = statement.fetch_all(&state.pool).await?;
    let mut logs = rows
        .into_iter()
        .map(|row| {
            let sequence = row.try_get("sequence")?;
            if !(1..=MAX_JSON_INTEGER).contains(&sequence) {
                return Err(AppError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "audit sequence is outside the JSON integer range",
                ));
            }
            Ok(AdminLog {
                sequence,
                action: row.try_get("action")?,
                entity_id: row.try_get("entity_id")?,
                occurred_at: row.try_get("occurred_at")?,
            })
        })
        .collect::<Result<Vec<_>, AppError>>()?;
    if matches!(cursor, Some((LogDirection::Newer, _))) {
        logs.reverse();
    }
    let mut previous_cursor = None;
    let mut next_cursor = None;
    if let (Some(first), Some(last)) = (logs.first(), logs.last()) {
        for (comparison, direction, sequence, destination) in [
            (">", "newer", first.sequence, &mut previous_cursor),
            ("<", "older", last.sequence, &mut next_cursor),
        ] {
            let sql = format!(
                "SELECT EXISTS(SELECT 1 FROM audit_events \
                WHERE occurred_at >= ?1 AND occurred_at < ?2 AND {LOG_INSTANCE_PREDICATE} \
                AND sequence {comparison} ?4)"
            );
            let exists: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .bind(&start_utc)
                .bind(&end_utc)
                .bind(query.instance_id)
                .bind(sequence)
                .fetch_one(&state.pool)
                .await?;
            if exists {
                *destination = Some(log_cursor(
                    &range_scope,
                    query.instance_id,
                    direction,
                    sequence,
                ));
            }
        }
    }
    Ok(Json(AdminLogs {
        end_date: (date != end_date).then_some(end_date),
        date,
        instance_id: query.instance_id,
        logs,
        previous_cursor,
        next_cursor,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_dates_are_strict_gregorian_calendar_dates() {
        for date in ["2024-02-29", "2026-09-23", "2000-02-29"] {
            assert!(valid_calendar_date(date), "{date}");
        }
        for date in [
            "",
            "2025-02-29",
            "1900-02-29",
            "2026-04-31",
            "2026-00-01",
            "2026-13-01",
            "0000-01-01",
            "2026-01-00",
            "2026-1-01",
            "2026-01-01Z",
            "２０２６-01-01",
        ] {
            assert!(!valid_calendar_date(date), "{date}");
        }
    }
}
