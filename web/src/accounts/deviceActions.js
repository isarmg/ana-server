import { useState } from "react";
import { useApp } from "../app/runtime.jsx";
import { validateEmpty } from "../shared/responses.js";
import { useMutation } from "../shared/ui.jsx";

export function useDeviceAction() {
  const { api, refresh } = useApp();
  const [operation, setOperation] = useState(null);
  const { busy, error, clearError, run } = useMutation();

  function selectDevice(device) {
    clearError();
    setOperation(device ? { id: device.id, name: device.name, deleting: device.status === "revoked" } : null);
  }

  function confirmDevice() {
    if (!operation) return;
    const { id, deleting } = operation;
    const path = `/api/v1/admin/instances/${encodeURIComponent(id)}${deleting ? "" : "/revoke"}`;
    run(
      async signal => validateEmpty(await api(path, { method: deleting ? "DELETE" : "POST", signal })),
      () => {
        setOperation(null);
        refresh();
      },
    );
  }

  return { operation, busy, error, selectDevice, confirmDevice };
}
