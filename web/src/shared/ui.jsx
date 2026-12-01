import { useCallback, useEffect, useId, useRef, useState } from "react";
import { safeRequestId } from "./api.js";
import { useApp } from "../app/runtime.jsx";

export function useResource(path, validate, refreshKey) {
  const { api } = useApp();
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
  }, [api, path, refreshKey, validate]);

  const setData = useCallback(data => {
    active.current?.abort();
    setResult({ path, data, error: null });
  }, [path]);
  const current = path && result?.path === path ? result : null;
  const error = current?.error ?? null;
  const lastData = current?.data ?? null;
  return { data: error ? null : lastData, error, lastData, setData };
}

export function useMutation() {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(null);
  const active = useRef(null);
  useEffect(() => () => active.current?.abort(), []);

  const run = async (action, onSuccess) => {
    if (active.current) return;
    const controller = new AbortController();
    active.current = controller;
    setBusy(true);
    setError(null);
    try {
      const response = await action(controller.signal);
      if (!controller.signal.aborted) onSuccess?.(response);
    } catch (failure) {
      if (!controller.signal.aborted) setError(failure);
    } finally {
      active.current = null;
      if (!controller.signal.aborted) setBusy(false);
    }
  };
  return { busy, error, clearError: () => setError(null), run };
}

export function Failure({ error, message, onRetry }) {
  const { t } = useApp();
  if (!error) return null;
  return <div className="xcss-error" role="alert">
    <div>{message ?? t("操作未能完成，请刷新核对。", "The operation did not complete. Refresh to check.")}</div>
    {safeRequestId(error.requestId) &&
      <p className="xcss-request-id">{t("请求标识：", "Request ID: ")}<code>{error.requestId}</code></p>}
    {onRetry && <button type="button" className="xcss-button" onClick={onRetry}>{t("重试", "Try again")}</button>}
  </div>;
}

export function Pagination({ page, cursor, onCursor, label }) {
  const { t } = useApp();
  const previous = page?.previous_cursor;
  const next = page?.next_cursor;
  return <nav className="xcss-actions" aria-label={label ?? t("账号分页", "Account pages")}>
    <button type="button" className="xcss-button" disabled={!cursor}
      onClick={() => onCursor(null)}>{t("首页", "First page")}</button>
    <button type="button" className="xcss-button" disabled={!previous}
      onClick={() => onCursor(previous)}>{t("上一页", "Previous page")}</button>
    <button type="button" className="xcss-button" disabled={!next}
      onClick={() => onCursor(next)}>{t("下一页", "Next page")}</button>
  </nav>;
}

export function Dialog({ title, onClose, children }) {
  const { t } = useApp();
  const label = useId();
  const dialog = useRef(null);
  useEffect(() => {
    const node = dialog.current;
    node.showModal();
    node.querySelector("[data-xcss-initial-focus]")?.focus();
    return () => node.close();
  }, []);
  return <dialog ref={dialog} className="xcss-dialog" aria-labelledby={label}
    onCancel={event => { event.preventDefault(); onClose(); }}>
    <div className="xcss-dialog-heading">
      <h2 id={label}>{title}</h2>
      <button type="button" className="xcss-button" aria-label={t("关闭", "Close")} onClick={onClose}>×</button>
    </div>
    {children}
  </dialog>;
}

export function IconButton({ label, path, onClick, className = "", disabled = false }) {
  return <button type="button" className={`xcss-button ${className}`} aria-label={label} title={label}
    onClick={onClick} disabled={disabled}>
    <svg width="1em" height="1em" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" aria-hidden="true">
      <path d={path} />
    </svg>
  </button>;
}
