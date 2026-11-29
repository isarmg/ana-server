const MAX_ERROR_BYTES = 64 * 1024;
const AUTH_PATHS = {
  login: "/api/v1/auth/login",
  logout: "/api/v1/auth/logout",
  session: "/api/v1/auth/session",
  account: "/api/v1/platform/administrators/self",
};

export { AUTH_PATHS };

export function safeRequestId(value) {
  return typeof value === "string" && /^[a-zA-Z0-9._:-]{1,128}$/.test(value);
}

export class ApiError extends Error {
  constructor(code, status = 0, requestId = null) {
    super(code);
    this.code = code;
    this.status = status;
    this.requestId = safeRequestId(requestId) ? requestId : null;
  }
}

function apiUrl(path) {
  if (!path.startsWith("/api/v1/") || /[#\\\u0000-\u001f\u007f]/.test(path)) {
    throw new ApiError("invalid_api_path");
  }
  const url = new URL(path, window.location.href);
  if (url.origin !== window.location.origin || !url.pathname.startsWith("/api/v1/") ||
      !["http:", "https:"].includes(url.protocol)) {
    throw new ApiError("invalid_api_path");
  }
  return url;
}

async function readJson(response, limit, requestId) {
  const reader = response.body?.getReader();
  const error = code => new ApiError(code, response.status, requestId);
  if (!reader) throw error("invalid_json_response");
  const decoder = new TextDecoder("utf-8", { fatal: true });
  try {
    if (Number(response.headers.get("content-length")) > limit) {
      throw error("response_too_large");
    }
    let received = 0;
    let payload = "";
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      received += value.byteLength;
      if (received > limit) throw error("response_too_large");
      payload += decoder.decode(value, { stream: true });
    }
    return JSON.parse(payload + decoder.decode());
  } catch (failure) {
    // Cancellation releases the transport even when the response is oversized.
    void reader.cancel().catch(() => {});
    if (failure instanceof ApiError || failure.name === "AbortError") throw failure;
    throw error("invalid_json_response");
  } finally {
    reader.releaseLock();
  }
}

export async function request(
  path,
  { method = "GET", body, signal, maxBytes = 1024 * 1024 } = {},
  csrf, unauthorized,
) {
  const url = apiUrl(path);
  const controller = new AbortController();
  const abort = () => controller.abort(signal.reason);
  signal?.addEventListener("abort", abort, { once: true });
  if (signal?.aborted) abort();
  const timer = setTimeout(() => controller.abort(new ApiError("request_timeout")), 10_000);
  const headers = { accept: "application/json" };
  if (csrf && !["GET", "HEAD", "OPTIONS", "TRACE"].includes(method)) {
    headers["x-csrf-token"] = csrf;
  }
  if (body !== undefined) headers["content-type"] = "application/json";

  try {
    const response = await fetch(url, {
      method,
      body: body === undefined ? undefined : JSON.stringify(body),
      headers,
      credentials: "same-origin",
      redirect: "error",
      cache: "no-store",
      signal: controller.signal,
    });
    const requestId = response.headers.get("x-request-id");
    if (response.status === 401) unauthorized?.();
    if (response.status === 204 || response.status === 205 || method === "HEAD" ||
        response.headers.get("content-length") === "0") {
      if (response.ok) return null;
      throw new ApiError("invalid_error_response", response.status, requestId);
    }
    const type = response.headers.get("content-type")?.split(";")[0].trim().toLowerCase();
    if (type !== "application/json" && !type?.endsWith("+json")) {
      throw new ApiError(response.ok ? "invalid_content_type" : "invalid_error_response", response.status, requestId);
    }
    const value = await readJson(response, response.ok ? maxBytes : MAX_ERROR_BYTES, requestId);
    if (response.ok) return value;
    const allowed = ["code", "message", "retryable", "request_id", "details"];
    const valid = value && typeof value === "object" && !Array.isArray(value) &&
      Object.keys(value).every(key => allowed.includes(key)) &&
      typeof value.code === "string" && /^[a-z][a-z0-9._-]{0,127}$/.test(value.code) &&
      typeof value.message === "string" && typeof value.retryable === "boolean" &&
      (value.request_id === undefined || safeRequestId(value.request_id)) &&
      (value.details === undefined || value.details && typeof value.details === "object" && !Array.isArray(value.details));
    throw new ApiError(valid ? value.code : "invalid_error_response", response.status,
      valid ? value.request_id ?? requestId : requestId);
  } catch (failure) {
    if (controller.signal.aborted) throw controller.signal.reason;
    if (failure instanceof ApiError) throw failure;
    throw new ApiError("network_error");
  } finally {
    clearTimeout(timer);
    signal?.removeEventListener("abort", abort);
  }
}
