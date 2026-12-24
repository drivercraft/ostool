import { studioHeaders, isStudio } from "./studio";
import { parseHumanChallenge } from "@/human-verification";
import {
  authSurface,
  clearBrowserSession,
  readAuthBootstrap,
} from "@/auth-session";
export { clearBrowserSession, notifyAuthChanged } from "@/auth-session";
import type { UserInput, RoleInput } from "@/types/api";
import type {
  AdminBoardUpsertRequest,
  AdminServerConfigResponse,
  AdminTftpConfigResponse,
  AdminTftpStatusResponse,
  BoardConfig,
  DtbFileResponse,
  ErrorResponse,
  LoaderImage,
  LoaderUpdateJob,
  TftpConfig,
  UpdateServerConfigRequest,
  VirtualDeviceSummary,
} from "@/types/api";

export type InvalidationTopic =
  | "listing"
  | "roles"
  | "rental_editor"
  | "profile"
  | "availability"
  | "session_history"
  | "audit"
  | "site"
  | "legal_history"
  | "account_settings"
  | "deployment"
  | "mail_deliveries"
  | "server"
  | "network"
  | "tftp"
  | "dtbs"
  | "device_documents"
  | "board_editor"
  | "boards"
  | "security"
  | "security_sessions"
  | "sessions"
  | "runtimes"
  | "virtual"
  | "ota"
  | "power_actions"
  | "tftp_status"
  | "device_document"
  | "live";

type RequestOptions = RequestInit & {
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
  return JSON.parse(text) as T;
}

let runtimeAuthentication = !isStudio && (readAuthBootstrap()?.enabled ?? true);
export const isPublicEdition = () => runtimeAuthentication;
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

type DtbUploadOptions = Pick<RequestOptions, "signal" | "uploadProgress">;

// One deadline covers connection queueing, sending, a possible shared login
// refresh and reading the reply. Never cancel another request's shared refresh.
async function writeDtb(path: string, options: RequestOptions) {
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

async function requestResponse(
  path: string,
  options: RequestOptions = {},
): Promise<Response> {
  const headers = studioHeaders(new Headers(options.headers));
  let body = options.body;

  if (options.bodyJson !== undefined) {
    headers.set("content-type", "application/json");
    body = JSON.stringify(options.bodyJson);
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
async function request<T>(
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

export type Capabilities = {
  mode: "local" | "lab";
  jobs: boolean;
  session_history: boolean;
  runtime_settings: boolean;
  tftp_management: boolean;
  host_qemu: boolean;
  site: boolean;
  device_connections: boolean;
  device_documents: boolean;
  force_delete: boolean;
  force_end: boolean;
  board_recovery: boolean;
  rentals: boolean;
  http_boot_requires_connection: boolean;
  trusted_permissions: string[];
  power_off_on_release: boolean;
};
export type AuthConfig = {
  capabilities?: Capabilities;
  site?: import("@/types/api").SiteView;
  edition: "local" | "public";
  enabled: boolean;
  allow_registration: boolean;
  database_available: boolean;
  captcha_required: boolean;
  registration_email_verification: boolean;
  email_security_available: boolean;
  password_reset_available?: boolean;
};
let authConfigRequest: Promise<AuthConfig> | undefined;
export const api = {
  cancelJob(id: string) {
    return request<void>("/api/v1/jobs/" + encodeURIComponent(id), {
      method: "DELETE",
      invalidates: ["live"],
    });
  },
  async jobLog(id: string, offset: number, signal: AbortSignal) {
    const response = await requestResponse(
      "/api/v1/jobs/" + encodeURIComponent(id) + "/log?offset=" + offset,
      { signal, cache: "no-store" },
    );
    const start = Number(response.headers.get("x-log-offset") ?? NaN);
    if (!Number.isSafeInteger(start) || start < 0)
      throw new Error("任务日志偏移量无效");
    return { start, bytes: new Uint8Array(await response.arrayBuffer()) };
  },
  saveDeviceDocument: (
    id: string,
    revision: number,
    document: import("@/types/api").DeviceDocument,
  ) =>
    request<import("@/types/api").DeviceDocumentView>(
      `/api/v1/admin/device-documents/${encodeURIComponent(id)}`,
      {
        method: "PUT",
        bodyJson: { revision, document },
        invalidates: ["device_documents", "device_document"],
      },
    ),
  legalVersion(kind: "terms" | "privacy", version: number) {
    return request<import("@/types/api").LegalDocument>(
      `/api/v1/site/legal/${kind}/${version}`,
    );
  },
  updateAccountSettings(
    revision: number,
    settings: import("@/types/api").AccountSettings,
    secret_updates?: import("@/types/api").SecretUpdates,
  ) {
    return request<void>("/api/v1/admin/account-settings", {
      method: "PUT",
      bodyJson: { revision, settings, secret_updates },
      invalidates: [
        "account_settings",
        "site",
        "deployment",
        "mail_deliveries",
        "security",
      ],
    });
  },
  updateSite(revision: number, settings: import("@/types/api").SiteSettings) {
    return request<void>("/api/v1/admin/site-settings", {
      method: "PUT",
      bodyJson: { revision, settings },
      invalidates: ["site", "legal_history", "deployment"],
    });
  },
  auditDetail(id: string) {
    return request<import("@/types/api").AuditEvent>(
      `/api/v1/admin/audits/${encodeURIComponent(id)}`,
    );
  },
  async exportAudit(filters: import("@/types/api").AuditFilters) {
    const params = new URLSearchParams();
    for (const [key, value] of Object.entries(filters)) {
      if (value !== undefined && value !== "") params.set(key, String(value));
    }
    return (
      await requestResponse(`/api/v1/admin/audits/export?${params}`)
    ).blob();
  },
  cleanupAudit(keep_days: number) {
    return request<{ deleted: number }>("/api/v1/admin/audits/cleanup", {
      method: "POST",
      bodyJson: { keep_days },
      invalidates: ["audit"],
    });
  },
  updateProfile(payload: {
    email: string;
    display_name: string;
    current_password?: string;
  }) {
    return request<void>("/api/v1/account/profile", {
      method: "PUT",
      bodyJson: payload,
      invalidates: ["profile", "security"],
    });
  },
  changePassword(current_password: string, new_password: string) {
    return request<void>("/api/v1/account/password", {
      method: "POST",
      bodyJson: { current_password, new_password },
      invalidates: ["profile", "security"],
    });
  },
  removeDeviceConnection(id: string) {
    return request<void>(
      `/api/v1/admin/boards/${encodeURIComponent(id)}/device-connection`,
      {
        method: "DELETE",
        invalidates: ["boards", "board_editor", "live"],
      },
    );
  },
  saveDeviceConnection(
    id: string,
    input: { endpoint: string; token?: string; ca_pem?: string | null },
  ) {
    return request<import("@/types/api").DeviceConnection>(
      `/api/v1/admin/boards/${encodeURIComponent(id)}/device-connection`,
      {
        method: "PUT",
        bodyJson: input,
        invalidates: ["boards", "board_editor", "live"],
      },
    );
  },
  applyRental(payload: import("@/types/api").RentalApplication) {
    return request<import("@/types/api").RentalApplicationResult>(
      "/api/v1/account/rental-requests",
      {
        method: "POST",
        bodyJson: payload,
        invalidates: ["listing", "rental_editor", "profile", "availability"],
      },
    );
  },
  releaseRental(id: string) {
    return request<void>(`/api/v1/account/rentals/${encodeURIComponent(id)}`, {
      method: "DELETE",
      invalidates: ["listing", "rental_editor", "profile", "availability"],
    });
  },
  withdrawRentalRequest(id: string) {
    return request<void>(
      `/api/v1/account/rental-requests/${encodeURIComponent(id)}`,
      {
        method: "DELETE",
        invalidates: ["listing", "rental_editor", "profile", "availability"],
      },
    );
  },
  reviewRentalRequest(
    id: string,
    decision: "approve" | "reject",
    note: string,
  ) {
    return request<void>(
      `/api/v1/admin/rental-requests/${encodeURIComponent(id)}/review`,
      {
        method: "POST",
        bodyJson: { decision, note },
        invalidates: ["listing", "rental_editor"],
      },
    );
  },
  createRental(payload: import("@/types/api").RentalInput) {
    return request<void>("/api/v1/admin/rentals", {
      method: "POST",
      bodyJson: payload,
      invalidates: ["listing", "rental_editor"],
    });
  },
  updateRental(id: string, payload: import("@/types/api").RentalInput) {
    return request<void>(`/api/v1/admin/rentals/${id}`, {
      method: "PUT",
      bodyJson: payload,
      invalidates: ["listing", "rental_editor"],
    });
  },
  cancelRental(id: string) {
    return request<void>(`/api/v1/admin/rentals/${id}`, {
      method: "DELETE",
      invalidates: ["listing", "rental_editor"],
    });
  },
  authConfig() {
    // StrictMode mounts effects twice; share the in-flight bootstrap request.
    return (authConfigRequest ??= request<AuthConfig>("/api/v1/auth/config")
      .then((config) => {
        runtimeAuthentication = config.enabled;
        return config;
      })
      .finally(() => {
        authConfigRequest = undefined;
      }));
  },
  createUser(payload: UserInput) {
    return request<void>("/api/v1/admin/users", {
      method: "POST",
      bodyJson: payload,
      invalidates: ["listing", "roles", "rental_editor", "security"],
    });
  },
  updateUser(id: string, payload: UserInput) {
    return request<void>(`/api/v1/admin/users/${id}`, {
      method: "PUT",
      bodyJson: payload,
      invalidates: ["listing", "roles", "rental_editor", "security"],
    });
  },
  setUserDisabled(id: string, disabled: boolean) {
    return request<void>(`/api/v1/admin/users/${encodeURIComponent(id)}`, {
      method: "PATCH",
      bodyJson: { disabled },
      invalidates: ["listing", "roles", "rental_editor", "security"],
    });
  },
  deleteUser(id: string) {
    return request<void>(`/api/v1/admin/users/${id}`, {
      method: "DELETE",
      invalidates: ["listing", "roles", "rental_editor", "security"],
    });
  },
  createRole(payload: RoleInput) {
    return request<void>("/api/v1/admin/roles", {
      method: "POST",
      bodyJson: payload,
      invalidates: ["roles", "listing", "rental_editor"],
    });
  },
  updateRole(id: string, payload: RoleInput) {
    return request<void>(`/api/v1/admin/roles/${id}`, {
      method: "PUT",
      bodyJson: payload,
      invalidates: ["roles", "listing", "rental_editor"],
    });
  },
  deleteRole(id: string) {
    return request<void>(`/api/v1/admin/roles/${id}`, {
      method: "DELETE",
      invalidates: ["roles", "listing", "rental_editor"],
    });
  },
  async logout() {
    try {
      await fetch("/api/v1/auth/logout", {
        method: "POST",
        credentials: "same-origin",
        headers: { "x-ostool-surface": authSurface() },
      });
    } finally {
      clearBrowserSession();
    }
  },
  adminLogin(email: string, password: string, verification: HumanProof) {
    return request<LoginResult>("/api/v1/admin/auth/login", {
      method: "POST",
      bodyJson: { email, password, verification },
      invalidates: [],
    });
  },
  login(email: string, password: string, verification: HumanProof) {
    return request<LoginResult>("/api/v1/auth/login", {
      method: "POST",
      bodyJson: { email, password, verification },
      invalidates: [],
    });
  },
  register(
    username: string,
    email: string,
    password: string,
    displayName: string,
    verification: HumanProof,
    emailChallenge?: { id: string; code: string },
    legal?: import("@/types/api").LegalConsent,
  ) {
    return request<LoginResult>("/api/v1/auth/register", {
      method: "POST",
      bodyJson: {
        username,
        email,
        password,
        display_name: displayName || null,
        legal,
        verification,
        email_challenge_id: emailChallenge?.id,
        email_code: emailChallenge?.code,
      },
      invalidates: [],
    });
  },
  async captcha(action: Exclude<HumanAction, "configuration_test">) {
    return parseHumanChallenge(
      await request<unknown>(`/api/v1/auth/captcha?action=${action}`),
      action,
    );
  },
  async configurationCaptcha() {
    return parseHumanChallenge(
      await request<unknown>("/api/v1/admin/account-settings/captcha"),
      "configuration_test",
    );
  },
  verifyConfigurationCaptcha(verification: HumanProof) {
    return request<{ verified: boolean }>(
      "/api/v1/admin/account-settings/captcha/verify",
      {
        method: "POST",
        bodyJson: verification,
        invalidates: ["account_settings", "security"],
      },
    );
  },
  verifyMfa(challenge_id: string, code: string) {
    return request<LoginResult>("/api/v1/auth/mfa/verify", {
      method: "POST",
      bodyJson: { challenge_id, code },
      invalidates: ["security", "profile"],
    });
  },
  stepUp(password: string, code: string) {
    return request<void>("/api/v1/auth/step-up", {
      method: "POST",
      bodyJson: { password, code },
      invalidates: [],
    });
  },
  securityStatus() {
    return request<SecurityStatus>("/api/v1/auth/security");
  },
  enrollMfa() {
    return request<MfaEnrollment>("/api/v1/auth/security/enrollment", {
      method: "POST",
      invalidates: ["security", "profile"],
    });
  },
  confirmMfa(challenge_id: string, code: string) {
    return request<{ recovery_codes: string[] }>(
      "/api/v1/auth/security/confirm",
      {
        method: "POST",
        bodyJson: { challenge_id, code },
        invalidates: ["security", "profile"],
      },
    );
  },
  disableMfa() {
    return request<void>("/api/v1/auth/security/mfa", {
      method: "DELETE",
      invalidates: ["security", "profile"],
    });
  },
  regenerateRecoveryCodes() {
    return request<{ recovery_codes: string[] }>(
      "/api/v1/auth/security/recovery-codes",
      { method: "POST", invalidates: ["security", "profile"] },
    );
  },
  revokeSession(id: string) {
    return request<{ current: boolean }>(
      `/api/v1/auth/security/sessions/${id}`,
      { method: "DELETE", invalidates: ["security", "security_sessions"] },
    );
  },
  revokeOtherSessions() {
    return request<void>("/api/v1/auth/security/sessions/others", {
      method: "POST",
      invalidates: ["security", "security_sessions"],
    });
  },
  testMailConnection(
    revision: number,
    settings: import("@/types/api").AccountSettings,
    secret_updates: import("@/types/api").SecretUpdates,
  ) {
    return request<{ message: string }>(
      "/api/v1/admin/account-settings/mail/test",
      {
        method: "POST",
        bodyJson: { revision, settings, secret_updates },
        invalidates: ["mail_deliveries"],
      },
    );
  },
  emailCode(
    email: string,
    action: "register" | "password_reset",
    verification: HumanProof,
  ) {
    return request<EmailChallenge>("/api/v1/auth/email-code", {
      method: "POST",
      bodyJson: { email, action, verification },
      invalidates: ["profile", "security"],
    });
  },
  verifyRegistrationEmail(email: string, challenge_id: string, code: string) {
    return request<{ verified: boolean }>(
      "/api/v1/auth/registration-email/verify",
      {
        method: "POST",
        bodyJson: { email, challenge_id, code },
        invalidates: ["profile", "security"],
      },
    );
  },
  resetPassword(challenge_id: string, code: string, new_password: string) {
    return request<void>("/api/v1/auth/password-reset", {
      method: "POST",
      bodyJson: { challenge_id, code, new_password },
      invalidates: ["profile", "security"],
    });
  },
  verifyEmailSend() {
    return request<EmailChallenge>("/api/v1/auth/security/email", {
      method: "POST",
      invalidates: ["security", "profile"],
    });
  },
  verifyEmailConfirm(challenge_id: string, code: string) {
    return request<void>("/api/v1/auth/security/email/confirm", {
      method: "POST",
      bodyJson: { challenge_id, code },
      invalidates: ["security", "profile"],
    });
  },
  authorizeDevice(user_code: string) {
    return request<void>("/api/v1/auth/device/authorize", {
      method: "POST",
      bodyJson: { user_code },
      invalidates: ["security"],
    });
  },
  me() {
    return request<AuthUser>("/api/v1/auth/me");
  },
  createPersonalAccessToken(name: string, expiresInDays?: number) {
    return request<PersonalAccessToken>("/api/v1/auth/personal-access-tokens", {
      method: "POST",
      bodyJson: { name, expires_in_days: expiresInDays || null },
      invalidates: ["profile", "security"],
    });
  },
  revokePersonalAccessToken(id: string) {
    return request<void>(
      `/api/v1/auth/personal-access-tokens/${encodeURIComponent(id)}`,
      { method: "DELETE", invalidates: ["profile", "security"] },
    );
  },
  uploadLoaderImage(
    file: File,
    version?: string,
    uploadProgress?: (loaded: number, total: number) => void,
  ) {
    return request<LoaderImage>("/api/v1/admin/loader-images", {
      method: "POST",
      headers: version ? { "X-Image-Version": version } : undefined,
      body: file,
      uploadProgress,
      invalidates: ["live"],
    });
  },
  deleteLoaderImage(imageSha256: string) {
    return request<void>(
      `/api/v1/admin/loader-images/${encodeURIComponent(imageSha256)}`,
      { method: "DELETE", invalidates: ["live"] },
    );
  },
  queueLoaderUpdate(boardId: string, imageSha256: string) {
    return request<LoaderUpdateJob>(
      `/api/v1/admin/boards/${encodeURIComponent(boardId)}/loader-updates`,
      {
        method: "POST",
        bodyJson: { image_sha256: imageSha256 },
        invalidates: ["ota", "live"],
      },
    );
  },
  cancelLoaderUpdate(boardId: string, updateId: string) {
    return request<LoaderUpdateJob>(
      `/api/v1/admin/boards/${encodeURIComponent(boardId)}/loader-updates/${encodeURIComponent(updateId)}`,
      { method: "DELETE", invalidates: ["ota", "live"] },
    );
  },
  powerAction(payload: {
    request_id: string;
    action: "on" | "off";
    power_management: import("@/types/api").PowerManagementConfig;
  }) {
    return request<import("./events").PowerResult>(
      "/api/v1/admin/power-actions",
      { method: "POST", bodyJson: payload, invalidates: ["live"] },
    );
  },
  getPowerAction(id: string) {
    return request<import("./events").PowerResult>(
      `/api/v1/admin/power-actions/${encodeURIComponent(id)}`,
    );
  },
  recoverPowerAction(id: string) {
    return request<import("./events").PowerResult>(
      `/api/v1/admin/power-actions/${encodeURIComponent(id)}/recover`,
      { method: "POST", invalidates: ["power_actions", "live"] },
    );
  },
  createVirtualDevice(macAddress?: string) {
    return request<VirtualDeviceSummary>("/api/v1/admin/virtual-devices", {
      method: "POST",
      bodyJson: { mac_address: macAddress || null },
      invalidates: ["virtual", "live"],
    });
  },
  deleteVirtualDevice(deviceId: string) {
    return request<void>(
      `/api/v1/admin/virtual-devices/${encodeURIComponent(deviceId)}`,
      {
        method: "DELETE",
        invalidates: ["virtual", "live"],
      },
    );
  },
  createDtb(dtbName: string, file: Blob, options?: DtbUploadOptions) {
    return writeDtb("/api/v1/admin/dtbs", {
      ...options,
      method: "POST",
      invalidates: ["dtbs", "boards", "board_editor", "live"],
      headers: {
        "X-Dtb-Name": dtbName,
      },
      body: file,
    });
  },
  updateDtb(
    currentName: string,
    nextName?: string | null,
    file?: Blob | null,
    options?: DtbUploadOptions,
  ) {
    const headers = new Headers();
    if (nextName) {
      headers.set("X-Dtb-Name", nextName);
    }
    return writeDtb(`/api/v1/admin/dtbs/${encodeURIComponent(currentName)}`, {
      ...options,
      method: "PUT",
      invalidates: ["dtbs", "boards", "board_editor", "live"],
      headers,
      body: file ?? undefined,
    });
  },
  setDtbDisabled(name: string, disabled: boolean) {
    return request<DtbFileResponse>(
      `/api/v1/admin/dtbs/${encodeURIComponent(name)}`,
      {
        method: "PATCH",
        bodyJson: { disabled },
        invalidates: ["dtbs", "boards", "board_editor", "live"],
      },
    );
  },
  deleteDtb(dtbName: string) {
    return request<void>(`/api/v1/admin/dtbs/${encodeURIComponent(dtbName)}`, {
      method: "DELETE",
      invalidates: ["dtbs", "boards", "board_editor", "live"],
    });
  },
  createBoard(payload: AdminBoardUpsertRequest) {
    return request<BoardConfig>("/api/v1/admin/boards", {
      method: "POST",
      bodyJson: payload,
      invalidates: ["boards", "board_editor", "device_documents", "live"],
    });
  },
  updateBoard(boardId: string, payload: AdminBoardUpsertRequest) {
    return request<BoardConfig>(
      `/api/v1/admin/boards/${encodeURIComponent(boardId)}`,
      {
        method: "PUT",
        bodyJson: payload,
        invalidates: ["boards", "board_editor", "device_documents", "live"],
      },
    );
  },
  setBoardDisabled(boardId: string, disabled: boolean) {
    return request<BoardConfig>(
      `/api/v1/admin/boards/${encodeURIComponent(boardId)}`,
      {
        method: "PATCH",
        bodyJson: { disabled },
        invalidates: ["boards", "board_editor", "live"],
      },
    );
  },
  deleteBoard(boardId: string, force = false) {
    return request<void>(
      `/api/v1/admin/boards/${encodeURIComponent(boardId)}${force ? "?force=true" : ""}`,
      {
        method: "DELETE",
        invalidates: ["boards", "board_editor", "device_documents", "live"],
      },
    );
  },
  deleteSessionHistory(sessionId: string) {
    return request<void>(
      `/api/v1/admin/session-history/${encodeURIComponent(sessionId)}`,
      { method: "DELETE", invalidates: ["session_history"] },
    );
  },
  deleteSession(sessionId: string, force = false) {
    return request<void>(
      `/api/v1/admin/sessions/${encodeURIComponent(sessionId)}${force ? "?force=true" : ""}`,
      {
        method: "DELETE",
        invalidates: ["sessions", "runtimes", "live", "session_history"],
      },
    );
  },
  updateTftpConfig(tftp: TftpConfig) {
    return request<AdminTftpConfigResponse>("/api/v1/admin/tftp", {
      method: "PUT",
      bodyJson: tftp,
      invalidates: ["tftp", "tftp_status", "live"],
    });
  },
  reconcileTftp() {
    return request<AdminTftpStatusResponse>("/api/v1/admin/tftp/reconcile", {
      method: "POST",
      invalidates: ["tftp_status", "live"],
    });
  },
  updateServerConfig(payload: UpdateServerConfigRequest) {
    return request<AdminServerConfigResponse>("/api/v1/admin/server-config", {
      method: "PUT",
      bodyJson: payload,
      invalidates: ["server", "network", "deployment", "live"],
    });
  },
};

export type HumanAction =
  | "login"
  | "admin_login"
  | "register"
  | "registration_email"
  | "password_reset"
  | "configuration_test";
export interface HumanProof {
  captcha_id?: string;
  captcha_code?: string;
}
export interface HumanChallenge {
  id: string;
  action: HumanAction;
  provider: "image" | "turnstile";
  image_data_url?: string;
  site_key?: string;
  cdata?: string;
  expires_in: number;
}
export type LoginResult =
  | { authenticated: true; enrollment_required?: boolean; mfa_required?: false }
  | { mfa_required: true; challenge_id: string; expires_in: number };
export interface SecurityStatus {
  enabled: boolean;
  available: boolean;
  recovery_codes_remaining: number;
  email_verified: boolean;
  email_verification_available: boolean;
  require_admin_mfa: boolean;
}
export interface MfaEnrollment {
  challenge_id: string;
  secret: string;
  otpauth_uri: string;
  qr_image: string;
  expires_in: number;
}
export interface SecuritySession {
  id: string;
  client: string;
  created_at: string;
  last_seen_at: string;
  expires_at: string;
  ip: string | null;
  user_agent: string | null;
  current: boolean;
}
export interface EmailChallenge {
  challenge_id: string;
  expires_in: number;
  resend_after: number;
  message: string;
}

export interface AuthUser {
  role_id?: string;
  permissions?: string[];
  can_access_admin?: boolean;
  allocation_policy?: import("@/types/api").AllocationPolicy;
  id: string;
  username: string;
  email: string;
  display_name: string | null;
  is_admin: boolean;
  mfa_enrollment_required?: boolean;
}

export interface PersonalAccessToken {
  id: string;
  token: string;
  name: string;
  expires_at: string | null;
}
