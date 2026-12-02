import { useCallback, useEffect, useRef, useState } from "react";
import { useApp } from "../app/runtime.jsx";

export function useResource(path, validate, attempt) {
  const { api, revision } = useApp();
  const [result, setResult] = useState(null);
  const active = useRef(null);

  useEffect(() => {
    if (!path) return;
    const controller = new AbortController();
    active.current = controller;
    const retainData = error => setResult(previous => ({
      path, data: previous?.path === path ? previous.data : null, error,
    }));
    retainData(null);
    api(path, { signal: controller.signal }).then(value => {
      if (!controller.signal.aborted) {
        setResult({ path, data: validate(value, path), error: null });
      }
    }).catch(error => {
      if (!controller.signal.aborted) retainData(error);
    });
    return () => {
      controller.abort();
      if (active.current === controller) active.current = null;
    };
  }, [api, path, revision, attempt, validate]);

  const setData = useCallback(data => {
    active.current?.abort();
    setResult({ path, data, error: null });
  }, [path]);
  const current = path && result?.path === path ? result : null;
  const error = current?.error ?? null;
  const lastData = current?.data ?? null;
  return { data: error ? null : lastData, error, lastData, setData };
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
