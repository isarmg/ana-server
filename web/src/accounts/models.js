import { cursors, fields, integer, items, record, string, verified } from "../shared/responses.js";

const timestampFormats = new Map();

function isInstance(value) {
  return record(value) && fields(value,
    ["id", "name", "platform", "status", "created_at", "last_seen_at"], string) &&
    typeof value.online === "boolean";
}

function isUser(value) {
  return record(value) && fields(value,
    ["id", "username", "display_name", "storage_path", "created_at", "last_seen_at"], string) &&
    fields(value, ["quota_bytes", "used_bytes", "pending_bytes", "device_count", "resource_count"], integer);
}

export function validateUser(value, expectedId) {
  return verified(value, isUser(value) && items(value.instances, 100, isInstance) &&
    (expectedId === undefined || value.id === expectedId));
}

export function validateOverview(value) {
  return verified(value, record(value) && cursors(value) && fields(value,
    ["total_users", "online_users", "unlimited_users", "used_bytes", "pending_bytes", "quota_bytes"], integer) &&
    items(value.users, 50, user => isUser(user) && integer(user.online_device_count) &&
      user.online_device_count <= user.device_count));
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
  if (!timestampFormats.has(locale)) {
    timestampFormats.set(locale, new Intl.DateTimeFormat(locale, {
      timeZone: "UTC", hourCycle: "h23",
      year: "numeric", month: "numeric", day: "numeric",
      hour: "numeric", minute: "numeric", second: "numeric",
    }));
  }
  return `${timestampFormats.get(locale).format(date)} UTC`;
}
