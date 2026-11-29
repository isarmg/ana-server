import { useCallback, useEffect, useRef, useState } from "react";
import { ApiError, request, safeRequestId } from "../shared/api.js";
import { record, string, verified, validateEmpty } from "../shared/responses.js";

const AUTH_PATHS = {
  login: "/api/v1/auth/login",
  logout: "/api/v1/auth/logout",
  session: "/api/v1/auth/session",
  account: "/api/v1/platform/administrators/self",
};

const LOADING = { phase: "loading" };
const ANONYMOUS = { phase: "anonymous" };

function validateSession(value) {
  return verified(value, record(value) && Object.keys(value).length === 5 &&
    value.authenticated === true && value.role === "admin" && safeRequestId(value.user_id) &&
    string(value.username) && /^[a-z0-9][a-z0-9._-]{1,62}[a-z0-9]$/.test(value.username) &&
    string(value.csrf_token) && /^[a-zA-Z0-9_-]{42}[AEIMQUYcgkosw048]$/.test(value.csrf_token));
}

export function useAuth() {
  const [auth, setAuth] = useState(LOADING);
  const [authBusy, setAuthBusy] = useState(false);
  const current = useRef(LOADING);
  const epoch = useRef(0);
  const operation = useRef(null);
  const logoutCsrf = useRef(null);

  const publish = useCallback(value => {
    epoch.current += 1;
    current.current = value;
    setAuth(value);
  }, []);

  const busy = useCallback(async action => {
    if (operation.current) throw new ApiError("auth_operation_pending");
    const controller = new AbortController();
    operation.current = controller;
    setAuthBusy(true);
    try {
      return await action(controller.signal);
    } finally {
      if (operation.current === controller) {
        operation.current = null;
        setAuthBusy(false);
      }
    }
  }, []);

  const api = useCallback((path, options) => {
    const from = epoch.current;
    return request(path, options, current.current.session?.csrf_token, () => {
      if (from === epoch.current && current.current.session) publish(ANONYMOUS);
    });
  }, [publish]);

  const restore = useCallback(() => busy(async signal => {
    if (current.current.phase === "logoutFailed") return;
    publish(LOADING);
    try {
      const session = validateSession(await request(AUTH_PATHS.session, { signal }));
      if (!signal.aborted) publish({ phase: "authenticated", session });
    } catch (error) {
      if (!signal.aborted) publish(error.status === 401 ? ANONYMOUS : { phase: "error", error });
    }
  }), [busy, publish]);

  useEffect(() => {
    void restore();
    return () => {
      operation.current?.abort();
      operation.current = null;
    };
  }, [restore]);

  const login = useCallback(body => busy(async signal => {
    const session = validateSession(await request(AUTH_PATHS.login, { method: "POST", body, signal }));
    if (!signal.aborted) {
      logoutCsrf.current = null;
      const landing = new URL(window.location.href);
      landing.hash = "accounts";
      window.history.replaceState(null, "", landing);
      publish({ phase: "authenticated", session });
    }
  }), [busy, publish]);

  const logout = useCallback(() => {
    if (operation.current) return;
    return busy(async signal => {
      logoutCsrf.current = current.current.session?.csrf_token ?? logoutCsrf.current;
      publish({ phase: "signingOut" });
      try {
        validateEmpty(await request(AUTH_PATHS.logout, { method: "POST", signal }, logoutCsrf.current));
      } catch (error) {
        if (!signal.aborted && !(error.status === 401 && error.code === "auth.session_required")) {
          publish({ phase: "logoutFailed", error });
          return;
        }
      }
      if (!signal.aborted) {
        logoutCsrf.current = null;
        publish(ANONYMOUS);
      }
    });
  }, [busy, publish]);

  const updateAccount = useCallback(body => busy(async signal => {
    validateEmpty(await api(AUTH_PATHS.account, { method: "POST", body, signal }));
    if (!signal.aborted) publish({ phase: "anonymous", accountUpdated: true });
  }), [api, busy, publish]);

  return { auth, authBusy, api, login, logout, restore, updateAccount };
}
