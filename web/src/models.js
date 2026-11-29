import { ApiError, safeRequestId } from "./api.js";
import { parseCalendarDate } from "./calendar.js";

const record = value => value !== null && typeof value === "object" && !Array.isArray(value);
const string = value => typeof value === "string";
const integer = value => Number.isSafeInteger(value) && value >= 0;
const fields = (value, names, valid) => names.every(name => valid(value[name]));
const items = (value, limit, valid) => Array.isArray(value) && value.length <= limit && value.every(valid);
const textOrNull = value => value === null || string(value);
const cursors = value => fields(value, ["previous_cursor", "next_cursor"], textOrNull);

function verified(value, valid) {
  if (!valid) throw new ApiError("platform.invalid_response", 502);
  return value;
}

export function validateEmpty(value) {
  return verified(value, value === null);
}

export function validateSession(value) {
  return verified(value, record(value) && Object.keys(value).length === 5 &&
    value.authenticated === true && value.role === "admin" && safeRequestId(value.user_id) &&
    string(value.username) && /^[a-z0-9][a-z0-9._-]{1,62}[a-z0-9]$/.test(value.username) &&
    string(value.csrf_token) && /^[a-zA-Z0-9_-]{42}[AEIMQUYcgkosw048]$/.test(value.csrf_token));
}

function isInstance(value) {
  return record(value) && fields(value,
    ["id", "name", "platform", "status", "created_at", "last_seen_at"], string) &&
    typeof value.online === "boolean";
}

function isUser(value) {
  return record(value) && fields(value,
    ["id", "username", "display_name", "storage_path", "created_at", "last_seen_at"], string) &&
    fields(value, ["quota_bytes", "used_bytes", "pending_bytes", "device_count", "resource_count"], integer) &&
    items(value.instances, 100, isInstance);
}

export function validateUser(value, expectedId) {
  return verified(value, isUser(value) && (expectedId === undefined || value.id === expectedId));
}

export function validateOverview(value) {
  return verified(value, record(value) && cursors(value) && fields(value,
    ["total_users", "online_users", "unlimited_users", "used_bytes", "pending_bytes", "quota_bytes"], integer) &&
    items(value.users, 50, isUser));
}

const canonicalDate = value => string(value) && parseCalendarDate(value) === value;

export function validateLogPage(value, path) {
  const parameters = new URL(path, "http://localhost").searchParams;
  const start = parameters.get("date") ?? parameters.get("start_date");
  const end = parameters.get("end_date") ?? start;
  return verified(value, record(value) && cursors(value) &&
    value.instance_id === parameters.get("instance_id") && canonicalDate(value.date) &&
    (value.end_date === undefined || canonicalDate(value.end_date) && value.end_date >= value.date) &&
    (start === null || start === value.date) && (end === null || end === (value.end_date ?? value.date)) &&
    items(value.logs, 50, item => record(item) && integer(item.sequence) &&
      fields(item, ["action", "entity_id", "occurred_at"], string)));
}

export function bytes(value) {
  const units = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
  let amount = Math.max(value, 0);
  let unit = 0;
  while (amount >= 1024 && unit < units.length - 1) {
    amount /= 1024;
    unit += 1;
  }
  return `${amount.toFixed(unit === 0 || amount >= 100 ? 0 : 1)} ${units[unit]}`;
}

export function deviceStatus(value, t) {
  if (value === "active") return t("可用", "Active");
  if (value === "revoked") return t("已撤销", "Revoked");
  return t("未知", "Unknown");
}

export function timestamp(value, locale, t) {
  if (!value || value === "—") return t("尚未登录", "No sign-in yet");
  if (!/(?:Z|[+-]\d{2}:\d{2})$/.test(value)) return t("未知", "Unknown");
  const date = new Date(value);
  if (!Number.isFinite(date.valueOf())) return t("未知", "Unknown");
  return `${date.toLocaleString(locale, { timeZone: "UTC", hourCycle: "h23" })} UTC`;
}
