import assert from "node:assert/strict";

export const session = {
  authenticated: true, user_id: "A".repeat(43), username: "admin@example.test", role: "admin", csrf_token: "A".repeat(43),
};
export const userId = "018f1f4b-7a5d-7b5f-8d31-123456789abc";
export const instanceId = "018f1f4b-7a5d-7b5f-8d31-123456789abd";
export const secondInstanceId = "018f1f4b-7a5d-7b5f-8d31-123456789abf";
export const createdUserId = "018f1f4b-7a5d-7b5f-8d31-123456789abe";
export const createdDeviceId = "018f1f4b-7a5d-7b5f-8d31-000000000001";
export const serverDate = "2042-07-06";
export const previousDate = "2042-07-05";
export const time = "2026-09-04T00:00:00Z";
const logBudgetPadding = "x".repeat(128 * 1024);

export function instance(overrides = {}) {
  return {
    id: instanceId, name: "验收手机", platform: "android", status: "active", online: false,
    created_at: time, last_seen_at: "", ...overrides,
  };
}

export function backupUser(overrides = {}) {
  return {
    id: userId, username: "backup@example.test", display_name: "验收备份账户", storage_path: "blobs/acceptance",
    quota_bytes: 123456789, used_bytes: 1024, pending_bytes: 512, device_count: 1, resource_count: 3,
    created_at: time, last_seen_at: time, instances: [instance()], ...overrides,
  };
}

export function createdUser(overrides = {}) {
  return backupUser({
    id: createdUserId, username: "new.backup@example.test", display_name: "新账号", storage_path: "blobs/automatic",
    quota_bytes: 107374182400, instances: [], used_bytes: 0, pending_bytes: 0, device_count: 0, resource_count: 0,
    ...overrides,
  });
}

function failure(route, status, code, message, request_id) {
  return route.fulfill({ status, json: { code, message, retryable: status === 503, request_id } });
}

function compareUsers(left, right) {
  const fold = value => value.replace(/[A-Z]/g, letter => letter.toLowerCase());
  for (const [a, b] of [[fold(left.display_name), fold(right.display_name)],
    [left.display_name, right.display_name], [left.id, right.id]]) {
    if (a !== b) return a < b ? -1 : 1;
  }
  return 0;
}

function onlineDeviceCount(instances) {
  return instances.filter(device => device.status === "active" && device.online).length;
}

function overview(route, state, params) {
  const cursor = params.get("cursor");
  state.overviewQueries.push(cursor);
  if (state.failNext.delete("overview")) return failure(route, 503, "platform.unavailable", "Unavailable");
  const { users } = state;
  const sorted = users.toSorted(compareUsers);
  const anchor = cursor === null ? null : JSON.parse(Buffer.from(cursor, "base64url").toString());
  const anchorUser = anchor && { display_name: anchor.name, id: anchor.id };
  const eligible = sorted.filter(user => !anchor || (anchor.before
    ? compareUsers(user, anchorUser) < 0 : compareUsers(user, anchorUser) > 0));
  const page = anchor?.before ? eligible.slice(-50) : eligible.slice(0, 50);
  const encode = (user, before) => Buffer.from(JSON.stringify({ name: user.display_name, id: user.id, before })).toString("base64url");
  return route.fulfill({ json: {
    users: page.map(({ instances, ...user }) => ({ ...user, online_device_count: onlineDeviceCount(instances) })),
    previous_cursor: page.length && sorted.some(user => compareUsers(user, page[0]) < 0) ? encode(page[0], true) : null,
    next_cursor: page.length && sorted.some(user => compareUsers(user, page.at(-1)) > 0) ? encode(page.at(-1), false) : null,
    total_users: users.length,
    online_users: users.filter(user => onlineDeviceCount(user.instances) > 0).length,
    unlimited_users: users.filter(user => user.quota_bytes === 0).length,
    used_bytes: users.reduce((sum, user) => sum + user.used_bytes, 0),
    pending_bytes: users.reduce((sum, user) => sum + user.pending_bytes, 0),
    quota_bytes: users.reduce((sum, user) => sum + user.quota_bytes, 0),
  } });
}

const latestLogs = Array.from({ length: 225 }, (_, index) => ({
  sequence: 226 - index, action: `fixture.audit.${224 - index}`,
  entity_id: index < 5 ? createdDeviceId : instanceId, occurred_at: `${serverDate} 00:00:00 +08:00`,
}));
const earlierLogs = [{ sequence: 1, action: "account.password.set", entity_id: userId, occurred_at: `${previousDate} 23:59:59 +08:00` }];

function logs(route, state, params) {
  const date = params.get("date");
  const startDate = params.get("start_date");
  const endDate = params.get("end_date");
  const scope = params.get("instance_id");
  const cursor = params.get("cursor");
  state.logQueries.push(date);
  state.logScopes.push(scope);
  if (cursor !== null && date === null && startDate === null) {
    return failure(route, 400, "platform.bad_request", "cursor requires an explicit date range");
  }
  assert.ok(date === null || date === serverDate || date === previousDate);
  assert.ok(scope === null || scope === instanceId || state.users.some(user => user.instances.some(device => device.id === scope)));
  const actualDate = date ?? startDate ?? serverDate;
  const cursorDate = endDate ? `${actualDate}/${endDate}` : actualDate;
  const cursorScope = scope ?? "all";
  const all = (actualDate === previousDate && endDate === null ? earlierLogs : latestLogs)
    .filter(log => scope === null || log.entity_id === scope);
  let page = all.slice(0, 50);
  if (cursor !== null) {
    const [expectedDate, expectedScope, direction, sequence] = cursor.split(":");
    assert.equal(expectedDate, cursorDate);
    assert.equal(expectedScope, cursorScope);
    page = direction === "newer"
      ? all.filter(log => log.sequence > Number(sequence)).slice(-50)
      : all.filter(log => log.sequence < Number(sequence)).slice(0, 50);
  }
  return route.fulfill({ json: {
    date: actualDate, ...(endDate ? { end_date: endDate } : {}), instance_id: scope, logs: page,
    previous_cursor: page.length && all.some(log => log.sequence > page[0].sequence)
      ? `${cursorDate}:${cursorScope}:newer:${page[0].sequence}` : null,
    next_cursor: page.length && all.some(log => log.sequence < page.at(-1).sequence)
      ? `${cursorDate}:${cursorScope}:older:${page.at(-1).sequence}` : null,
    transport_budget_fixture: state.failNext.delete("oversized-logs") ? "x".repeat(1024 * 1024 + 1) : logBudgetPadding,
  } });
}

async function details(route, state, id) {
  state.detailQueries.push(id);
  if (state.failNext.delete("details")) return failure(route, 503, "platform.unavailable", "Unavailable");
  const user = structuredClone(state.users.find(item => item.id === id));
  if (state.detailHold) await state.detailHold.promise;
  return user ? route.fulfill({ json: user }) : failure(route, 404, "platform.not_found", "not found", "fixture-not-found");
}

async function updateProfile(route, state) {
  const input = route.request().postDataJSON();
  state.profileRequests.push(input);
  const user = state.users.find(item => item.id === userId);
  assert.ok(user);
  const { basis, ...profile } = input;
  const current = Object.fromEntries(Object.keys(profile).map(field => [field, user[field]]));
  if (basis && Object.keys(current).some(field => basis[field] !== current[field])) {
    return failure(route, 409, "admin.profile_changed", "account settings changed");
  }
  assert.deepEqual(basis, current);
  if (profile.storage_path === "blobs/assigned-elsewhere") {
    return failure(route, 409, "conflict", "storage path overlap", "path-conflict-123");
  }
  if (profile.storage_path !== current.storage_path && (user.used_bytes || user.pending_bytes)) {
    return failure(route, 409, "admin.storage_in_use", "storage_path cannot change", "storage-in-use-123");
  }
  if (state.expectedQuotaUpdates.length) assert.equal(input.quota_bytes, state.expectedQuotaUpdates.shift());
  Object.assign(user, profile);
  if (state.profileHold) await state.profileHold.promise;
  return route.fulfill({ json: user });
}

function createAccount(route, state) {
  assert.deepEqual(route.request().postDataJSON(), {
    username: "new.backup@example.test", display_name: "新账号", password: "a-sample-backup-password",
  });
  if (state.failNext.delete("create")) return failure(route, 500, "platform.internal", "SECRET", "create-failure-123");
  const user = createdUser();
  state.users.push(user);
  return route.fulfill({ status: 201, json: user });
}

function updateDevice(route, state, id, remove) {
  const user = state.users.find(item => item.instances.some(device => device.id === id));
  assert.ok(user);
  const device = user.instances.find(item => item.id === id);
  if (!remove) {
    device.status = "revoked";
    device.online = false;
    if (state.failNext.delete("revoke-response")) return route.abort("failed");
  } else {
    if (device.status !== "revoked") return failure(route, 409, "conflict", "Revoke before deleting");
    if (state.failNext.delete("delete")) return failure(route, 409, "conflict", "SECRET backup path", "delete-failure-123");
    user.instances = user.instances.filter(item => item.id !== id);
    user.device_count = user.instances.length;
  }
  return route.fulfill({ status: 204 });
}

function routeApi(route, state) {
  const request = route.request();
  const { pathname: path, searchParams } = new URL(request.url());
  const method = request.method();
  if (method !== "GET") {
    assert.equal(request.headers()["x-csrf-token"], session.csrf_token);
    state.mutations.push({ path, method });
  }
  switch (`${method} ${path}`) {
    case "GET /api/v1/auth/session": return route.fulfill({ json: session });
    case "GET /api/v1/admin/overview": return overview(route, state, searchParams);
    case "GET /api/v1/admin/logs": return logs(route, state, searchParams);
    case "POST /api/v1/admin/users": return createAccount(route, state);
    case `PUT /api/v1/admin/users/${userId}`: return updateProfile(route, state);
    case `PUT /api/v1/admin/users/${createdUserId}/password`:
      assert.deepEqual(request.postDataJSON(), { username: "new.backup@example.test", password: "a-replacement-password" });
      return route.fulfill({ status: 204 });
  }
  const detail = path.match(/^\/api\/v1\/admin\/users\/([^/]+)$/);
  if (detail && method === "GET") return details(route, state, detail[1]);
  const device = path.match(/^\/api\/v1\/admin\/instances\/([^/]+)(\/revoke)?$/);
  if (device && (device[2] ? method === "POST" : method === "DELETE")) {
    return updateDevice(route, state, device[1], !device[2]);
  }
  throw new Error(`Unexpected API request ${method} ${path}`);
}

export async function withAdminPage(browser, users, scenario) {
  const context = await browser.newContext({
    locale: "zh-CN", timezoneId: "UTC", colorScheme: "light", viewport: { width: 390, height: 844 },
  });
  const errors = [];
  const state = {
    users, mutations: [], logQueries: [], logScopes: [], overviewQueries: [], detailQueries: [], profileRequests: [],
    expectedQuotaUpdates: [], profileHold: null, detailHold: null, failNext: new Set(),
  };
  try {
    const page = await context.newPage();
    page.on("pageerror", error => errors.push(error.message));
    await page.route("**/api/v1/**", route => routeApi(route, state));
    await scenario(page, state);
    assert.deepEqual(errors, []);
  } finally {
    state.profileHold?.resolve();
    state.detailHold?.resolve();
    await context.close();
  }
}
