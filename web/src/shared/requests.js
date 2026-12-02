import { useCallback, useEffect, useRef, useState } from "react";
import { useApp } from "../app/runtime.jsx";

export function useResource(path, validate, { attempt, enabled = true } = {}) {
  const { api, revision } = useApp();
  const [result, setResult] = useState(null);
  const active = useRef(null);

  useEffect(() => {
    if (!path || !enabled) return;
    const controller = new AbortController();
    const request = { path, revision, attempt, controller };
    active.current = request;
    const retainData = (error, pending) => setResult(previous => ({
      request, data: previous?.request.path === path ? previous.data : null, error, pending,
    }));
    retainData(null, true);
    api(path, { signal: controller.signal }).then(value => {
      if (!controller.signal.aborted) {
        setResult({ request, data: validate(value, path), error: null, pending: false });
      }
    }).catch(error => {
      if (!controller.signal.aborted) retainData(error, false);
    });
    return () => {
      controller.abort();
      if (active.current === request) active.current = null;
    };
  }, [api, path, revision, attempt, enabled, validate]);

  const setData = useCallback(data => {
    const request = active.current;
    if (request?.path !== path) return;
    request.controller.abort();
    setResult({ request, data, error: null, pending: false });
  }, [path]);
  const current = path && result?.request.path === path ? result : null;
  const error = current?.error ?? null;
  const lastData = current?.data ?? null;
  const settled = !!current && current.request.revision === revision && current.request.attempt === attempt && !current.pending;
  return { data: error ? null : lastData, error, lastData, setData, settled };
}

export function useMutations() {
  const [{ pending, errors }, setState] = useState({ pending: null, errors: {} });
  const active = useRef(null);
  useEffect(() => () => active.current?.abort(), []);

  function setError(name, error) {
    setState(previous => (previous.errors[name] ?? null) === error
      ? previous : { ...previous, errors: { ...previous.errors, [name]: error } });
  }

  async function run(name, action, onSuccess) {
    if (active.current) return;
    const controller = new AbortController();
    active.current = controller;
    setState(previous => ({ pending: name, errors: { ...previous.errors, [name]: null } }));
    try {
      const response = await action(controller.signal);
      if (!controller.signal.aborted) onSuccess?.(response);
    } catch (failure) {
      if (!controller.signal.aborted) setError(name, failure);
    } finally {
      active.current = null;
      if (!controller.signal.aborted) setState(previous => ({ ...previous, pending: null }));
    }
  }

  function action(name) {
    return {
      busy: pending === name,
      error: errors[name] ?? null,
      clearError: () => setError(name, null),
      run: (work, onSuccess) => run(name, work, onSuccess),
    };
  }

  return { busy: pending !== null, action };
}
