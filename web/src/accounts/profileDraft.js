import { trimWhitespace, validDisplayName } from "./displayName.js";

const GIB = 1_073_741_824;

export const emptyProfileDraft = { edits: {}, savedQuota: null };

function quotaBytes(value) {
  const text = value.trim();
  const gib = Number(text);
  const bytes = Math.round(gib * GIB);
  if (!text || !Number.isFinite(gib) || gib < 0 || (gib > 0 && bytes === 0) || !Number.isSafeInteger(bytes)) {
    return null;
  }
  return bytes;
}

export function describeProfile(user, draft) {
  const { username, display_name, storage_path, quota_bytes } = user;
  const basis = { username, display_name, storage_path, quota_bytes };
  const currentText = {
    display_name,
    storage_path,
    quota_bytes: draft.savedQuota?.bytes === quota_bytes
      ? draft.savedQuota.text : String(quota_bytes / GIB),
  };
  const values = Object.fromEntries(Object.entries(currentText).map(([field, value]) => [
    field, draft.edits[field]?.value ?? value,
  ]));
  const bytes = draft.edits.quota_bytes ? quotaBytes(values.quota_bytes) : quota_bytes;
  const conflicts = Object.keys(draft.edits).filter(field => {
    const current = basis[field];
    return current !== draft.edits[field].basis &&
      current !== (field === "quota_bytes" ? bytes : trimWhitespace(values[field]));
  });
  const payload = !conflicts.length && validDisplayName(values.display_name) && bytes !== null
    ? { username, display_name: values.display_name, storage_path: values.storage_path, quota_bytes: bytes, basis }
    : null;
  return { basis, currentText, values, conflicts, payload };
}

export function editProfileField(draft, profile, field, value) {
  const edits = { ...draft.edits };
  if (value === profile.currentText[field]) delete edits[field];
  else edits[field] = { value, basis: edits[field]?.basis ?? profile.basis[field] };
  return { ...draft, edits };
}

export function discardProfileConflicts(draft, conflicts) {
  const edits = { ...draft.edits };
  for (const field of conflicts) delete edits[field];
  return { ...draft, edits };
}

export function savedProfileDraft(profile, reply) {
  const bytes = profile.payload.quota_bytes;
  return {
    edits: {},
    savedQuota: reply.quota_bytes === bytes ? { text: profile.values.quota_bytes, bytes } : null,
  };
}
