import { ApiError } from "./api.js";

export const record = value => value !== null && typeof value === "object" && !Array.isArray(value);
export const string = value => typeof value === "string";
export const integer = value => Number.isSafeInteger(value) && value >= 0;
export const fields = (value, names, valid) => names.every(name => valid(value[name]));
export const items = (value, limit, valid) => Array.isArray(value) && value.length <= limit && value.every(valid);
const textOrNull = value => value === null || string(value);
export const cursors = value => fields(value, ["previous_cursor", "next_cursor"], textOrNull);

export function verified(value, valid) {
  if (!valid) throw new ApiError("platform.invalid_response", 502);
  return value;
}

export function validateEmpty(value) {
  return verified(value, value === null);
}
