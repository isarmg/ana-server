import { validateEmpty } from "../shared/responses.js";

export function deviceAction(device) {
  return { id: device.id, deleting: device.status === "revoked" };
}

export async function requestDeviceAction(api, { id, deleting }, signal) {
  const path = `/api/v1/admin/instances/${encodeURIComponent(id)}${deleting ? "" : "/revoke"}`;
  return validateEmpty(await api(path, { method: deleting ? "DELETE" : "POST", signal }));
}
