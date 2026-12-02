import assert from "node:assert/strict";
import {
  describeProfile, discardProfileConflicts, editProfileField, emptyProfileDraft, savedProfileDraft,
} from "../src/accounts/profileDraft.js";
import { describeLogQuery, initialLogQuery, logPath, logQueryReducer } from "../src/logs/logPage.js";
import { request } from "../src/shared/api.js";

export function checkProfileDraft() {
  const user = {
    username: "backup@example.test", display_name: "备份账号", storage_path: "blobs/root", quota_bytes: 123456789,
  };
  const initial = describeProfile(user, emptyProfileDraft);
  assert.equal(initial.payload.quota_bytes, 123456789, "an untouched quota preserves its exact bytes");

  let draft = editProfileField(emptyProfileDraft, initial, "display_name", "\u0085本地名称\u00a0");
  draft = editProfileField(draft, describeProfile(user, draft), "quota_bytes", "0.10");
  const concurrent = { ...user, display_name: "服务端名称", storage_path: "blobs/moved" };
  const conflicting = describeProfile(concurrent, draft);
  assert.deepEqual(conflicting.conflicts, ["display_name"]);
  assert.equal(conflicting.payload, null);

  const savedByAnotherSession = describeProfile({ ...concurrent, display_name: "本地名称" }, draft);
  assert.deepEqual(savedByAnotherSession.conflicts, [], "server normalization of the same edit is not a conflict");

  const merged = describeProfile(concurrent, discardProfileConflicts(draft, conflicting.conflicts));
  assert.equal(merged.values.display_name, concurrent.display_name);
  assert.equal(merged.values.quota_bytes, "0.10", "only fields in conflict are discarded");
  assert.equal(merged.payload.storage_path, concurrent.storage_path);
  assert.deepEqual(merged.payload.basis, concurrent);
  assert.equal(merged.payload.quota_bytes, 107374182);

  const savedUser = { ...concurrent, quota_bytes: merged.payload.quota_bytes };
  const saved = savedProfileDraft(merged, savedUser);
  assert.equal(describeProfile(savedUser, saved).values.quota_bytes, "0.10");
  assert.notEqual(describeProfile({ ...savedUser, quota_bytes: 1 }, saved).values.quota_bytes, "0.10");
}

export function checkLogQuery() {
  const date = "2042-07-06";
  const defaultRange = { start: date, end: date };
  const firstPage = { date };
  const loaded = logQueryReducer(initialLogQuery, { type: "loaded", page: firstPage });
  assert.deepEqual(describeLogQuery(loaded, 0), { range: undefined, visibleRange: defaultRange, cursor: null, attempt: 0 });
  assert.equal(logQueryReducer(loaded, { type: "loaded", page: firstPage }), loaded);

  const next = logQueryReducer(loaded, { type: "move", revision: 0, cursor: "older", page: firstPage });
  const paging = describeLogQuery(next, 0);
  assert.equal(logPath(paging.range, paging.cursor, "device"), `/api/v1/admin/logs?date=${date}&cursor=older&instance_id=device`);
  assert.deepEqual(describeLogQuery(next, 1), describeLogQuery(loaded, 0), "global refresh drops an implicit cursor date");

  const range = { start: "2042-07-05", end: date };
  const filtered = logQueryReducer(next, { type: "reload", range });
  const filteredPage = { date: range.start, end_date: range.end };
  const filteredNext = logQueryReducer(filtered, { type: "move", revision: 1, cursor: "older", page: filteredPage });
  const retried = logQueryReducer(filteredNext, { type: "reload" });
  assert.deepEqual(describeLogQuery(retried, 1), { range, visibleRange: range, cursor: null, attempt: 2 });
}

export async function checkRejectedResponse() {
  const originalFetch = globalThis.fetch;
  globalThis.window = { location: new URL("https://admin.ana.invalid/admin/") };
  try {
    for (const [status, code] of [[200, "invalid_content_type"], [503, "invalid_error_response"]]) {
      let canceled = false;
      const body = new ReadableStream({ cancel() { canceled = true; } });
      globalThis.fetch = async () => new Response(body, { status, headers: { "content-type": "text/html" } });
      await assert.rejects(request("/api/v1/admin/overview"), { status, code });
      assert.equal(canceled, true, "rejected HTML responses cannot keep downloading");
    }
  } finally {
    globalThis.fetch = originalFetch;
    delete globalThis.window;
  }
}
