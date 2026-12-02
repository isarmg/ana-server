use axum::{Json, extract::State, http::StatusCode};
use chrono::{NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use uuid::Uuid;

use crate::{error::AppError, platform::server_http::ContractQuery, routes::AppState};

use super::MAX_JSON_INTEGER;

const PAGE_SIZE: usize = 50;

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

fn parse_calendar_date(date: &str) -> Option<NaiveDate> {
    // Chrono validates the calendar; the API requires a positive year and fixed-width ASCII.
    if date.len() != 10
        || date.starts_with("0000")
        || !date.bytes().enumerate().all(|(index, byte)| match index {
            4 | 7 => byte == b'-',
            _ => byte.is_ascii_digit(),
        })
    {
        return None;
    }
    date.parse().ok()
}

// A cursor belongs to a specific date and instance scope. The sequence is the
// stable order even when many events have the same second-resolution timestamp.
#[derive(Clone, Copy)]
enum LogDirection {
    Older,
    Newer,
}

fn log_cursor(
    date: &str,
    instance_id: Option<Uuid>,
    direction: LogDirection,
    sequence: i64,
) -> String {
    let scope = instance_id.map_or_else(|| "all".to_owned(), |id| id.to_string());
    let direction = match direction {
        LogDirection::Older => "older",
        LogDirection::Newer => "newer",
    };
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
const LOG_SCOPE: &str = "occurred_at >= ?1 AND occurred_at < ?2 AND (?3 IS NULL OR \
    (entity_kind = 'device' AND entity_id = ?3) OR \
    (actor_kind = 'device' AND actor_id = ?3) OR \
    (actor_kind = 'api_key' AND actor_id IN (SELECT id FROM api_keys WHERE device_id = ?3)))";

fn select_log_range(query: &LogsQuery) -> Result<(NaiveDate, NaiveDate), AppError> {
    let (start, end) = match (&query.date, &query.start_date, &query.end_date) {
        (None, None, None) => {
            if query.cursor.is_some() {
                return Err(AppError::bad_request(
                    "cursor requires an explicit date range",
                ));
            }
            let today = Utc::now().date_naive();
            return Ok((today, today));
        }
        (Some(date), None, None) => (date.as_str(), date.as_str()),
        (None, Some(start), Some(end)) => (start.as_str(), end.as_str()),
        _ => {
            return Err(AppError::bad_request(
                "provide date or both start_date and end_date",
            ));
        }
    };
    let (Some(start), Some(end)) = (parse_calendar_date(start), parse_calendar_date(end)) else {
        return Err(AppError::bad_request("dates must be valid YYYY-MM-DD"));
    };
    if start > end {
        return Err(AppError::bad_request(
            "end_date must not precede start_date",
        ));
    }
    Ok((start, end))
}

pub(crate) async fn logs(
    State(state): State<AppState>,
    ContractQuery(query): ContractQuery<LogsQuery>,
) -> Result<Json<AdminLogs>, AppError> {
    let (start, end) = select_log_range(&query)?;
    let date = start.to_string();
    let end_date = end.to_string();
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
    // SQLite timestamps use UTC in fixed-width YYYY-MM-DD HH:MM:SS format.
    let start_utc = format!("{date} 00:00:00");
    let end_utc = if end_date == "9999-12-31" {
        return Err(AppError::bad_request("date is outside the supported range"));
    } else {
        format!("{} 00:00:00", end + chrono::Days::new(1))
    };
    let (direction, anchor) = cursor
        .map_or((LogDirection::Older, None), |(direction, sequence)| {
            (direction, Some(sequence))
        });
    let (order, page_bound, opposite_bound) = match direction {
        LogDirection::Older => ("DESC", "<", ">="),
        LogDirection::Newer => ("ASC", ">", "<="),
    };
    // The closest row to the anchor starts the page. Rows on the opposite
    // side are therefore at or beyond the anchor, even if it no longer exists.
    let (sequence_predicate, opposite_page) = if anchor.is_some() {
        (
            format!("AND sequence {page_bound} ?4"),
            format!(
                "EXISTS(SELECT 1 FROM audit_events WHERE {LOG_SCOPE} AND sequence {opposite_bound} ?4)"
            ),
        )
    } else {
        (String::new(), "0".to_owned())
    };
    // Only internal literals are interpolated. All request values are bound.
    let row_limit = PAGE_SIZE + 1;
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
               strftime('%Y-%m-%dT%H:%M:%SZ', occurred_at) AS occurred_at,
               {opposite_page} AS has_opposite_page
        FROM audit_events
        WHERE {LOG_SCOPE}
        {sequence_predicate} ORDER BY sequence {order} LIMIT {row_limit}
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
    let has_more = rows.len() > PAGE_SIZE;
    let has_opposite = rows
        .first()
        .map(|row| row.try_get("has_opposite_page"))
        .transpose()?
        .unwrap_or(false);
    let mut logs = rows
        .into_iter()
        .take(PAGE_SIZE)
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
    let (has_older, has_newer) = match direction {
        LogDirection::Older => (has_more, has_opposite),
        LogDirection::Newer => {
            logs.reverse();
            (has_opposite, has_more)
        }
    };
    let previous_cursor = logs.first().filter(|_| has_newer).map(|first| {
        log_cursor(
            &range_scope,
            query.instance_id,
            LogDirection::Newer,
            first.sequence,
        )
    });
    let next_cursor = logs.last().filter(|_| has_older).map(|last| {
        log_cursor(
            &range_scope,
            query.instance_id,
            LogDirection::Older,
            last.sequence,
        )
    });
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
        for date in [
            "0001-01-01",
            "2000-02-29",
            "2024-02-29",
            "2026-09-23",
            "9999-12-31",
        ] {
            assert!(parse_calendar_date(date).is_some(), "{date}");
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
            "2026- 1-01",
            "2026-01- 1",
            "+026-01-01",
            "2026/01/01",
            "2026-01-01Z",
            "２０２６-01-01",
        ] {
            assert!(parse_calendar_date(date).is_none(), "{date}");
        }
    }
}
