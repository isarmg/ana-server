//! Administration DTOs decode the wire shape and validate request binding.
use serde::{
    Deserialize, Serialize,
    de::{DeserializeOwned, Error as _},
};
use serde_json::Value;
use xcss_web::api::{self, ApiError};

const MAX_EXACT_INTEGER: u64 = (1 << 53) - 1;
const USERS_PATH: &str = "/api/v1/admin/users";

pub(crate) trait AdminReply: DeserializeOwned {
    const EMPTY: bool = false;
    fn matches_request(&self, path: &str) -> bool;
}

pub(crate) fn decode<T: AdminReply>(value: Value, path: &str) -> Result<T, ApiError> {
    let valid_shape = if T::EMPTY {
        value.is_null()
    } else {
        value.is_object()
    };
    if valid_shape {
        let reply = api::decode_response::<T>(value)?;
        if reply.matches_request(path) {
            return Ok(reply);
        }
    }
    Err(ApiError::local("invalid_response_contract"))
}

impl AdminReply for () {
    const EMPTY: bool = true;

    fn matches_request(&self, _: &str) -> bool {
        true
    }
}

fn exact_integer<'de, D: serde::Deserializer<'de>>(decoder: D) -> Result<u64, D::Error> {
    let value = u64::deserialize(decoder)?;
    if value > MAX_EXACT_INTEGER {
        return Err(D::Error::custom(
            "integer exceeds the administration API range",
        ));
    }
    Ok(value)
}

fn object_list<'de, D, T, const MAX: usize>(decoder: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: DeserializeOwned,
{
    let values = Vec::<Value>::deserialize(decoder)?;
    if values.len() > MAX {
        return Err(D::Error::custom(
            "too many entries in administration response",
        ));
    }
    values
        .into_iter()
        .map(|value| {
            if !value.is_object() {
                return Err(D::Error::custom(
                    "administration list entry must be an object",
                ));
            }
            serde_json::from_value(value).map_err(D::Error::custom)
        })
        .collect()
}

fn present_string<'de, D: serde::Deserializer<'de>>(
    decoder: D,
) -> Result<Option<String>, D::Error> {
    String::deserialize(decoder).map(Some)
}

fn route(path: &str) -> &str {
    path.split('?').next().unwrap()
}

fn query<'a>(path: &'a str, key: &str) -> Option<&'a str> {
    path.split_once('?')?.1.split('&').find_map(|item| {
        let (name, value) = item.split_once('=')?;
        (name == key).then_some(value)
    })
}

fn calendar_date(value: &str) -> bool {
    crate::common::date_validate(&crate::common::date_parts(value)).is_ok_and(|date| date == value)
}

#[derive(Clone, Debug, Deserialize)]
pub struct Instance {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub status: String,
    #[serde(rename = "created_at")]
    _created_at: String,
    pub last_seen_at: String,
    pub online: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct User {
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub storage_path: String,
    #[serde(rename = "created_at")]
    _created_at: String,
    #[serde(rename = "last_seen_at")]
    _last_seen_at: String,
    #[serde(deserialize_with = "exact_integer")]
    pub quota_bytes: u64,
    #[serde(deserialize_with = "exact_integer")]
    pub used_bytes: u64,
    #[serde(rename = "pending_bytes", deserialize_with = "exact_integer")]
    _pending_bytes: u64,
    #[serde(rename = "device_count", deserialize_with = "exact_integer")]
    _device_count: u64,
    #[serde(rename = "resource_count", deserialize_with = "exact_integer")]
    _resource_count: u64,
    #[serde(deserialize_with = "object_list::<_, Instance, 100>")]
    pub instances: Vec<Instance>,
}

impl AdminReply for User {
    fn matches_request(&self, path: &str) -> bool {
        let path = route(path);
        path == USERS_PATH || path.strip_prefix("/api/v1/admin/users/") == Some(self.id.as_str())
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Cursors {
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub previous_cursor: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub next_cursor: Option<String>,
}

pub trait Paged {
    fn cursors(&self) -> &Cursors;
}

#[derive(Clone, Debug, Deserialize)]
pub struct Overview {
    #[serde(deserialize_with = "exact_integer")]
    pub total_users: u64,
    #[serde(deserialize_with = "exact_integer")]
    pub online_users: u64,
    #[serde(deserialize_with = "exact_integer")]
    pub unlimited_users: u64,
    #[serde(deserialize_with = "exact_integer")]
    pub used_bytes: u64,
    #[serde(deserialize_with = "exact_integer")]
    pub pending_bytes: u64,
    #[serde(deserialize_with = "exact_integer")]
    pub quota_bytes: u64,
    #[serde(deserialize_with = "object_list::<_, User, 50>")]
    pub users: Vec<User>,
    #[serde(flatten)]
    cursors: Cursors,
}

impl Paged for Overview {
    fn cursors(&self) -> &Cursors {
        &self.cursors
    }
}

impl AdminReply for Overview {
    fn matches_request(&self, path: &str) -> bool {
        route(path) == "/api/v1/admin/overview"
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct LogEntry {
    pub action: String,
    pub entity_id: String,
    pub occurred_at: String,
    #[serde(rename = "sequence", deserialize_with = "exact_integer")]
    _sequence: u64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct LogPage {
    pub date: String,
    #[serde(default, deserialize_with = "present_string")]
    pub end_date: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    instance_id: Option<String>,
    #[serde(deserialize_with = "object_list::<_, LogEntry, 50>")]
    pub logs: Vec<LogEntry>,
    #[serde(flatten)]
    cursors: Cursors,
}

impl Paged for LogPage {
    fn cursors(&self) -> &Cursors {
        &self.cursors
    }
}

impl AdminReply for LogPage {
    fn matches_request(&self, path: &str) -> bool {
        let start = query(path, "date").or_else(|| query(path, "start_date"));
        let end = query(path, "end_date").or(start);
        let last_date = self.end_date.as_deref().unwrap_or(&self.date);
        route(path) == "/api/v1/admin/logs"
            && self.instance_id.as_deref() == query(path, "instance_id")
            && start.is_none_or(|date| self.date == date)
            && end.is_none_or(|date| last_date == date)
            && calendar_date(&self.date)
            && self
                .end_date
                .as_deref()
                .is_none_or(|date| calendar_date(date) && date >= self.date.as_str())
    }
}

#[derive(Serialize)]
pub struct UpdateUser {
    pub username: String,
    pub display_name: String,
    pub storage_path: String,
    pub quota_bytes: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn quota_is_exact_and_user_remains_bound_to_path() {
        let value = json!({"id":"a","username":"user","display_name":"A","storage_path":"/backup","created_at":"now","last_seen_at":"now","quota_bytes":9007199254740991u64,"used_bytes":1,"pending_bytes":0,"device_count":0,"resource_count":0,"instances":[]});
        let user = decode::<User>(value.clone(), "/api/v1/admin/users/a").unwrap();
        assert_eq!(user.quota_bytes, MAX_EXACT_INTEGER);
        assert!(decode::<User>(value.clone(), "/api/v1/admin/users/b").is_err());
        for bad in [json!(1.5), json!(MAX_EXACT_INTEGER + 1)] {
            let mut value = value.clone();
            value["quota_bytes"] = bad;
            assert!(decode::<User>(value, "/api/v1/admin/users/a").is_err());
        }
    }

    #[test]
    fn update_body_does_not_round_unchanged_quota() {
        let input = UpdateUser {
            username: "a".into(),
            display_name: "A".into(),
            storage_path: "/backup".into(),
            quota_bytes: MAX_EXACT_INTEGER,
        };
        assert_eq!(
            api::encode_json_body(&input).unwrap()["quota_bytes"].as_u64(),
            Some(MAX_EXACT_INTEGER)
        );
    }

    #[test]
    fn log_calendar_and_envelope() {
        let value = json!({"date":"2032-12-30","instance_id":null,"logs":[],"previous_cursor":null,"next_cursor":null});
        assert!(decode::<LogPage>(value.clone(), "/api/v1/admin/logs").is_ok());
        let mut invalid_date = value.clone();
        invalid_date["date"] = json!("2023-02-30");
        assert!(decode::<LogPage>(invalid_date, "/api/v1/admin/logs").is_err());
        let mut missing_scope = value.clone();
        missing_scope.as_object_mut().unwrap().remove("instance_id");
        assert!(decode::<LogPage>(missing_scope, "/api/v1/admin/logs").is_err());
        let mut missing_cursor = value;
        missing_cursor
            .as_object_mut()
            .unwrap()
            .remove("next_cursor");
        assert!(decode::<LogPage>(missing_cursor, "/api/v1/admin/logs").is_err());
    }

    #[test]
    fn logs_bind_requested_scope_and_date_range() {
        let value = json!({"date":"2032-12-30","end_date":"2032-12-31","instance_id":"fixture-id","logs":[],"next_cursor":null,"previous_cursor":null});
        assert!(decode::<LogPage>(
            value.clone(),
            "/api/v1/admin/logs?start_date=2032-12-30&end_date=2032-12-31&instance_id=fixture-id"
        ).is_ok());
        for path in [
            "/api/v1/admin/logs?start_date=2032-12-30&end_date=2032-12-31",
            "/api/v1/admin/logs?date=2032-12-30&instance_id=fixture-id",
            "/api/v1/admin/logs?start_date=2032-12-29&end_date=2032-12-31&instance_id=fixture-id",
            "/api/v1/admin/logs?start_date=2032-12-30&end_date=2032-12-31&instance_id=other",
        ] {
            assert!(decode::<LogPage>(value.clone(), path).is_err());
        }
    }
}
