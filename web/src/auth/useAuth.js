import { useCallback, useEffect, useRef, useState } from "react";
import { ApiError, request, safeRequestId } from "../shared/api.js";
import { record, string, verified, validateEmpty } from "../shared/responses.js";
import { validUsername } from "./credentials.js";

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
    validUsername(value.username) &&
    string(value.csrf_token) && /^[a-zA-Z0-9_-]{42}[AEIMQUYcgkosw048]$/.test(value.csrf_token));
}

async function readSession(signal) {
  return validateSession(await request(AUTH_PATHS.session, { signal }));
}

function csrfRejected(error) {
  return error.status === 403 && error.code === "auth.csrf_rejected";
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

  const api = useCallback(async (path, options) => {
    const from = epoch.current;
    const session = current.current.session;
    const isCurrent = () => from === epoch.current && !options?.signal?.aborted;
    try {
      return await request(path, options, session?.csrf_token);
    } catch (error) {
      if (session && isCurrent()) {
        if (error.status === 401) publish(ANONYMOUS);
        else if (csrfRejected(error)) {
          // A sign-in in another tab can replace the cookie while this tab is open.
          // Recover the session for the next user action without replaying this write.
          try {
            const refreshed = await readSession(options?.signal);
            if (isCurrent()) publish({ phase: "authenticated", session: refreshed });
          } catch (failure) {
            if (isCurrent() && failure.status === 401) publish(ANONYMOUS);
          }
        }
      }
      throw error;
    }
  }, [publish]);

  const restore = useCallback(() => busy(async signal => {
    if (current.current.phase === "logoutFailed") return;
    publish(LOADING);
    try {
      const session = await readSession(signal);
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
        logoutCsrf.current ??= (await readSession(signal)).csrf_token;
        validateEmpty(await request(AUTH_PATHS.logout, { method: "POST", signal }, logoutCsrf.current));
      } catch (error) {
        if (csrfRejected(error)) logoutCsrf.current = null;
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
