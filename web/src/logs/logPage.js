import { cursors, fields, integer, items, record, string, verified } from "../shared/responses.js";
import { parseCalendarDate } from "./calendar.js";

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

export function logPath(range, cursor, instanceId) {
  const query = new URLSearchParams();
  if (range) {
    if (range.start === range.end) query.set("date", range.start);
    else {
      query.set("start_date", range.start);
      query.set("end_date", range.end);
    }
  }
  if (cursor !== null) query.set("cursor", cursor);
  if (instanceId) query.set("instance_id", instanceId);
  return `/api/v1/admin/logs${query.size === 0 ? "" : `?${query}`}`;
}

function pageRange(page) {
  return { start: page.date, end: page.end_date ?? page.date };
}

export const initialLogQuery = { applied: null, resolved: null, selection: null, attempt: 0 };

export function describeLogQuery(state, revision) {
  const selection = state.selection?.revision === revision ? state.selection : null;
  return {
    range: state.applied ?? selection?.range,
    visibleRange: state.applied ?? state.resolved,
    cursor: selection?.cursor ?? null,
    attempt: state.attempt,
  };
}

export function logQueryReducer(state, action) {
  switch (action.type) {
    case "loaded": {
      const resolved = pageRange(action.page);
      return state.resolved?.start === resolved.start && state.resolved.end === resolved.end
        ? state : { ...state, resolved };
    }
    case "reload":
      return {
        ...state, applied: action.range ?? state.applied, selection: null, attempt: state.attempt + 1,
      };
    case "move":
      return { ...state, selection: { revision: action.revision, cursor: action.cursor, range: pageRange(action.page) } };
  }
  return state;
}
