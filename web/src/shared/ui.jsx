import { useEffect, useId, useRef } from "react";
import { safeRequestId } from "./api.js";
import { useApp } from "../app/runtime.jsx";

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
