import { parseWireJson, checkRevision } from "./wire";
import { studioHeaders, isStudio } from "../studio";
import {
  authSurface,
  clearBrowserSession,
  readAuthBootstrap,
} from "@/auth-session";
import type { DtbFileResponse, ErrorResponse } from "@/types/api.generated";
import type { InvalidationTopic } from "../topics";

export type { InvalidationTopic } from "../topics";

export type RequestOptions = RequestInit & {
  bodyJson?: unknown;
  uploadProgress?: (loaded: number, total: number) => void;
  invalidates?: readonly InvalidationTopic[];
};

const NETWORK_ERROR_MESSAGE =
  "无法连接 ostool-server，服务可能正在安装、升级或重启，连接恢复后将自动同步状态。";

async function readJsonBody<T>(response: Response): Promise<T | undefined> {
  const text = await response.text();
  if (!text.trim()) {
    return undefined;
  }
  return parseWireJson(text) as T;
}

let runtimeAuthentication = !isStudio && (readAuthBootstrap()?.enabled ?? true);
export const isPublicEdition = () => runtimeAuthentication;
export const setPublicEdition = (enabled: boolean) => {
  runtimeAuthentication = enabled;
};
export class ApiRequestError extends Error {
  constructor(
    message: string,
    public code: string,
    public status: number,
    public details?: Record<string, unknown>,
    public retryAfterSeconds?: number,
  ) {
    super(message);
  }
}
export function classifyEditError(error: unknown) {
  if (error instanceof ApiRequestError) {
    if (error.status === 401 || error.status === 403) return "denied";
    if (error.status === 404) return "missing";
    if (error.status === 409) {
      if (error.code === "board_incarnation_conflict") return "replaced";
      if (error.code.endsWith("_revision_conflict")) return "revision";
    }
  }
  return "retry";
}

let refreshing: Promise<void> | undefined;
export async function refreshAuth() {
  const refresh = async () => {
    const response = await fetch("/api/v1/auth/refresh", {
      method: "POST",
      credentials: "same-origin",
      headers: { "x-ostool-surface": authSurface() },
    });
    if (!response.ok) {
      const failure = await readJsonBody<ErrorResponse>(response).catch(
        () => undefined,
      );
      if (response.status === 401) clearBrowserSession();
      throw new ApiRequestError(
        failure?.message ??
          (response.status === 401
            ? "登录已过期，请重新登录"
            : NETWORK_ERROR_MESSAGE),
        failure?.code ??
          (response.status === 401 ? "unauthorized" : "service_unavailable"),
        response.status,
      );
    }
  };
  if (!refreshing)
    refreshing = (
      navigator.locks
        ? navigator.locks.request<void>(
            `ostool:${authSurface()}:refresh`,
            async () => {
              await refresh();
            },
          )
        : refresh()
    ).finally(() => {
      refreshing = undefined;
    });
  return refreshing;
}
let stepUp: Promise<void> | undefined;
function verifyIdentity() {
  if (!stepUp)
    stepUp = new Promise<void>((resolve, reject) =>
      window.dispatchEvent(
        new CustomEvent("ostool:step-up", { detail: { resolve, reject } }),
      ),
    ).finally(() => {
      stepUp = undefined;
    });
  return stepUp;
}

function uploadResponse(
  path: string,
  headers: Headers,
  file: Blob,
  progress: (loaded: number, total: number) => void,
  method: string,
  signal?: AbortSignal | null,
): Promise<Response> {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    xhr.open(method, path);
    xhr.withCredentials = true;
    headers.forEach((value, name) => xhr.setRequestHeader(name, value));
    xhr.upload.onprogress = (event) =>
      progress(event.loaded, event.lengthComputable ? event.total : 0);
    xhr.upload.onload = () => progress(file.size, file.size);
    const abort = () => xhr.abort();
    signal?.addEventListener("abort", abort, { once: true });
    xhr.onloadend = () => signal?.removeEventListener("abort", abort);
    xhr.onload = () =>
      resolve(
        new Response(xhr.responseText || null, {
          status: xhr.status,
          statusText: xhr.statusText,
          headers: {
            "content-type":
              xhr.getResponseHeader("content-type") ?? "application/json",
          },
        }),
      );
    xhr.onerror =
      xhr.onabort =
      xhr.ontimeout =
        () => reject(new Error(NETWORK_ERROR_MESSAGE));
    progress(0, file.size);
    xhr.send(file);
  });
}

// One deadline covers connection queueing, sending, a possible shared login
// refresh and reading the reply. Never cancel another request's shared refresh.
export async function writeDtb(path: string, options: RequestOptions) {
  const controller = new AbortController();
  const { signal } = controller;
  const cancel = () =>
    controller.abort(
      new Error("已取消请求。请核对 DTB 列表，服务器可能已保存更改。"),
    );
  const timeout = setTimeout(
    () =>
      controller.abort(
        new Error("DTB 请求超过 120 秒。请先核对 DTB 列表，再决定是否重试。"),
      ),
    120_000,
  );
  const stopped = new Promise<never>((_, reject) => {
    signal.onabort = () => reject(signal.reason);
  });
  options.signal?.addEventListener("abort", cancel, { once: true });
  if (options.signal?.aborted) cancel();
  try {
    const saved = await Promise.race([
      stopped,
      request<DtbFileResponse>(path, { ...options, signal }),
    ]);
    if (!saved?.name) throw new Error("未收到 DTB 保存结果，请核对文件列表。");
    return saved;
  } finally {
    clearTimeout(timeout);
    options.signal?.removeEventListener("abort", cancel);
  }
}

export async function requestResponse(
  path: string,
  options: RequestOptions = {},
): Promise<Response> {
  const headers = studioHeaders(new Headers(options.headers));
  let body = options.body;

  if (options.bodyJson !== undefined) {
    headers.set("content-type", "application/json");
    body = JSON.stringify(options.bodyJson, checkRevision);
  }

  headers.set("x-ostool-surface", authSurface());
  const send = () => {
    options.signal?.throwIfAborted();
    return options.uploadProgress && body instanceof Blob
      ? uploadResponse(
          path,
          headers,
          body,
          options.uploadProgress,
          options.method ?? "POST",
          options.signal,
        )
      : fetch(path, {
          ...options,
          credentials: "same-origin",
          headers,
          body,
        }).catch(() => {
          throw new Error(NETWORK_ERROR_MESSAGE);
        });
  };
  let response = await send();
  const authentication =
    path.startsWith("/api/v1/auth/") &&
    ![
      "/api/v1/auth/me",
      "/api/v1/auth/device/authorize",
      "/api/v1/auth/personal-access-tokens",
    ].includes(path) &&
    !path.startsWith("/api/v1/auth/security");
  if (
    isPublicEdition() &&
    response.status === 401 &&
    !authentication &&
    path !== "/api/v1/admin/auth/login"
  ) {
    await refreshAuth();
    response = await send();
  }
  if (!response.ok) {
    const error =
      (await readJsonBody<ErrorResponse>(response).catch(() => null)) ?? null;
    if (
      response.status === 403 &&
      error?.code === "reauth_required" &&
      authSurface() === "website" &&
      path !== "/api/v1/auth/step-up"
    ) {
      await verifyIdentity();
      response = await send();
      if (response.ok) return response;
    }
    const failure = response.bodyUsed
      ? error
      : ((await readJsonBody<ErrorResponse>(response).catch(() => null)) ??
        error);
    throw new ApiRequestError(
      failure?.code === "captcha_configuration_invalid"
        ? "Cloudflare 人机验证配置无效，请联系管理员检查 Site Key 和 Secret Key。"
        : failure?.message || `请求失败：${response.status}`,
      failure?.code || "request_failed",
      response.status,
      failure?.details as Record<string, unknown> | undefined,
      response.headers.has("retry-after") &&
        /^\d+$/.test(response.headers.get("retry-after")!)
        ? Math.max(1, Number(response.headers.get("retry-after")))
        : undefined,
    );
  }

  return response;
}
export async function request<T>(
  path: string,
  options: RequestOptions = {},
): Promise<T> {
  if (
    options.method &&
    options.method !== "GET" &&
    options.invalidates === undefined
  ) {
    throw new Error(
      `missing invalidation declaration for ${options.method} ${path}`,
    );
  }
  const result = (await readJsonBody<T>(
    await requestResponse(path, options),
  )) as T;
  if (options.method && options.method !== "GET" && !options.signal?.aborted) {
    for (const listener of writes) listener(options.invalidates);
  }
  return result;
}

const writes = new Set<(invalidates?: readonly InvalidationTopic[]) => void>();
export function observeWrites(
  listener: (invalidates?: readonly InvalidationTopic[]) => void,
) {
  writes.add(listener);
  return () => writes.delete(listener);
}
export function readResource<T>(path: string, signal: AbortSignal) {
  return request<T>("/api/v1/" + path, { signal, cache: "no-store" });
}
