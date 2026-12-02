import { useEffect, useReducer } from "react";
import { useAccount } from "../accounts/requests.js";
import { useApp } from "../app/runtime.jsx";
import { useResource } from "../shared/requests.js";
import { describeLogQuery, initialLogQuery, logPath, logQueryReducer, validateLogPage } from "./logPage.js";

export function useLogView(userId, deviceId) {
  const { revision } = useApp();
  const scoped = userId !== null;
  const { data: user, error: userError, settled: accountSettled } = useAccount(userId);
  const instance = deviceId !== null
    ? user?.instances.find(device => device.id === deviceId)
    : user?.instances[0];

  const [state, dispatch] = useReducer(logQueryReducer, initialLogQuery);
  const { range, visibleRange, cursor, attempt } = describeLogQuery(state, revision);
  const path = scoped && !instance ? null : logPath(range, cursor, instance?.id);
  const { data: page, error } = useResource(path, validateLogPage, { attempt, enabled: !scoped || accountSettled });

  useEffect(() => {
    if (page) dispatch({ type: "loaded", page });
  }, [page]);

  function reload() {
    dispatch({ type: "reload" });
  }

  function applyRange(range) {
    dispatch({ type: "reload", range });
  }

  function move(nextCursor) {
    if (nextCursor === null) reload();
    else if (page) dispatch({ type: "move", revision, cursor: nextCursor, page });
  }

  return { scoped, instance, userError, page, error, visibleRange, cursor, reload, applyRange, move };
}
