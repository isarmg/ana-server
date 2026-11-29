//! Bounded readback of emitted log records for contract and recovery tests.

use super::*;
use chrono::DateTime;
use std::io::{BufRead, Read};

#[derive(Clone, Copy, Debug, Default)]
pub struct LogFilter<'a> {
    pub instance_id: Option<&'a str>,
    pub scope: Option<Scope>,
    pub since: Option<&'a str>,
    pub until: Option<&'a str>,
    pub minimum_level: Option<Level>,
    pub event: Option<&'a str>,
    pub request_id: Option<&'a str>,
    pub task_id: Option<&'a str>,
}

#[derive(Clone, Copy, Debug)]
pub struct QueryLimits {
    pub max_input_bytes: usize,
    pub max_records: usize,
}
impl Default for QueryLimits {
    fn default() -> Self {
        Self {
            max_input_bytes: 64 * 1024 * 1024,
            max_records: 1000,
        }
    }
}

/// Query exact structured fields with byte and result-count bounds. An
/// incomplete or malformed line is an error, never an empty success result.
pub fn query(
    mut reader: impl BufRead,
    filter: LogFilter<'_>,
    limits: QueryLimits,
) -> Result<Vec<LogRecord>, LogError> {
    if limits.max_input_bytes == 0 || limits.max_records == 0 {
        return Err(LogError::InvalidLimits);
    }
    let since = filter.since.map(parse_time).transpose()?;
    let until = filter.until.map(parse_time).transpose()?;
    if since.zip(until).is_some_and(|(since, until)| since > until) {
        return Err(LogError::InvalidLimits);
    }
    let mut result = Vec::new();
    let mut total = 0usize;
    loop {
        let mut line = Vec::new();
        (&mut reader)
            .take(MAX_RECORD_BYTES as u64 + 1)
            .read_until(b'\n', &mut line)?;
        if line.is_empty() {
            break;
        }
        total = total
            .checked_add(line.len())
            .ok_or(LogError::QueryLimitExceeded)?;
        if total > limits.max_input_bytes {
            return Err(LogError::QueryLimitExceeded);
        }
        if line.len() > MAX_RECORD_BYTES {
            return Err(LogError::RecordTooLarge);
        }
        if line.last() != Some(&b'\n') {
            return Err(LogError::InvalidRecord);
        }
        let record = parse_record(&line)?;
        let time = parse_time(&record.timestamp)?;
        if filter
            .instance_id
            .is_none_or(|id| record.instance_id.as_deref() == Some(id))
            && filter.scope.is_none_or(|scope| record.scope == scope)
            && since.is_none_or(|since| time >= since)
            && until.is_none_or(|until| time <= until)
            && filter
                .minimum_level
                .is_none_or(|level| record.level >= level)
            && filter.event.is_none_or(|event| record.event == event)
            && filter.request_id.is_none_or(|id| {
                record
                    .request_id
                    .as_ref()
                    .map(crate::platform::error::RequestId::as_str)
                    == Some(id)
            })
            && filter
                .task_id
                .is_none_or(|id| record.task_id.as_deref() == Some(id))
        {
            if result.len() >= limits.max_records {
                return Err(LogError::QueryLimitExceeded);
            }
            result.push(record);
        }
    }
    Ok(result)
}

fn parse_time(timestamp: &str) -> Result<DateTime<Utc>, LogError> {
    if !timestamp.ends_with('Z') {
        return Err(LogError::InvalidRecord);
    }
    DateTime::parse_from_rfc3339(timestamp)
        .map(|time| time.with_timezone(&Utc))
        .map_err(|_| LogError::InvalidRecord)
}

fn parse_record(line: &[u8]) -> Result<LogRecord, LogError> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Raw {
        timestamp: String,
        level: Level,
        service: String,
        component: String,
        event: String,
        message: String,
        scope: Scope,
        instance_id: Option<String>,
        instance_type: Option<String>,
        request_id: Option<crate::platform::error::RequestId>,
        task_id: Option<String>,
        error_code: Option<crate::platform::error::ErrorCode>,
        #[serde(default)]
        attributes: Map<String, Value>,
    }
    let raw: Raw = serde_json::from_slice(line).map_err(|_| LogError::InvalidRecord)?;
    parse_time(&raw.timestamp)?;
    if raw.event.starts_with("common.") {
        let common = CommonEvent::from_name(&raw.event).ok_or(LogError::InvalidRecord)?;
        let definition = common.definition();
        if (raw.component.as_str(), raw.level, raw.message.as_str())
            != (definition.0, definition.2, definition.3)
            || (raw.scope == Scope::Instance
                && !matches!(
                    common,
                    CommonEvent::DependencyUnavailable | CommonEvent::TaskFailed
                ))
        {
            return Err(LogError::InvalidRecord);
        }
    } else {
        product_event(&raw.service, &raw.event)?;
    }
    if (raw.scope == Scope::Instance) != raw.instance_id.is_some()
        || (raw.scope == Scope::Server && raw.instance_type.is_some())
    {
        return Err(LogError::InvalidRecord);
    }
    if let Some(id) = &raw.instance_id {
        identifier(id)?;
    }
    if let Some(kind) = &raw.instance_type {
        identifier(kind)?;
    }
    if let Some(id) = &raw.task_id {
        identifier(id)?;
    }
    let mut record = LogRecord::build(
        &raw.service,
        &raw.component,
        &raw.event,
        &raw.message,
        raw.level,
        raw.instance_id,
    )?;
    record.timestamp = raw.timestamp;
    record.scope = raw.scope;
    record.instance_type = raw.instance_type;
    record.request_id = raw.request_id;
    record.task_id = raw.task_id;
    record.error_code = raw.error_code;
    let mut attributes = Value::Object(raw.attributes);
    redact(&mut attributes);
    record.attributes = attributes
        .as_object_mut()
        .expect("attributes object")
        .clone();
    Ok(record)
}
