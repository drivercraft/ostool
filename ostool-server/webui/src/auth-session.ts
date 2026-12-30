import { parseWireJson } from "./api/transport/wire";
import type { AuthConfig } from "@/types/api.generated";
export function readAuthBootstrap(): AuthConfig | undefined {
  const element = document.getElementById("ostool-bootstrap");
  if (!element?.textContent) return;
  try {
    const value = parseWireJson(element.textContent) as AuthConfig;
    if (
      ["local", "public"].includes(value.edition) &&
      typeof value.enabled === "boolean"
    )
      return value;
  } catch {
    /* The regular API remains available if HTML bootstrap data is absent. */
  }
}

export type AuthSurface = "admin" | "website";
let applicationSurface: AuthSurface | undefined;
export function configureAuthSurface(surface: AuthSurface) {
  applicationSurface = surface;
}
export const authSurface = (): AuthSurface =>
  applicationSurface ??
  (window.location.pathname === "/qcl" ||
  window.location.pathname.startsWith("/qcl/")
    ? "admin"
    : "website");
export const authEvent = (surface: AuthSurface = authSurface()) =>
  surface === "admin" ? "ostool:admin-auth" : "ostool:auth";
export const sessionSignalKey = (surface: AuthSurface = authSurface()) =>
  `ostool.${surface}.session-state`;

// Remember login in this tab even if storage becomes unavailable later.
// Repeated 401s while loading the profile must not trigger a refresh loop.
const signaled = new Set<AuthSurface>();
export function notifyAuthChanged() {
  const surface = authSurface();
  signaled.add(surface);
  try {
    localStorage.setItem(sessionSignalKey(surface), crypto.randomUUID());
  } catch {
    // Cross-tab notification is best effort.
  }
  window.dispatchEvent(new Event(authEvent(surface)));
}
export function clearBrowserSession() {
  const surface = authSurface();
  const key = sessionSignalKey(surface);
  let present = signaled.delete(surface);
  try {
    const stored = localStorage.getItem(key) !== null;
    localStorage.removeItem(key);
    present ||= stored;
  } catch {
    // A failed cross-tab signal must not interrupt logout.
  }
  if (present) window.dispatchEvent(new Event(authEvent(surface)));
}
export function loginUrl(surface: AuthSurface = authSurface()) {
  if (surface === "website") return "/login";
  const redirect = window.location.pathname + window.location.search;
  return `/qcl/login?redirect=${encodeURIComponent(safeAdminRedirect(redirect))}`;
}
export function safeAdminRedirect(value: string | null) {
  if (!value || !value.startsWith("/qcl/") || /[\\\u0000-\u0020]/.test(value))
    return "/qcl/overview";
  const path = new URL(value, window.location.origin);
  return path.origin === window.location.origin &&
    path.pathname.startsWith("/qcl/") &&
    path.pathname !== "/qcl/login" &&
    path.pathname !== "/qcl/login/"
    ? path.pathname + path.search + path.hash
    : "/qcl/overview";
}

/** Website login returns only to member pages or the shared application page. */
export function safeWebsiteRedirect(value: string | null) {
  if (
    !value ||
    !value.startsWith("/") ||
    value.startsWith("//") ||
    /[\\\u0000-\u0020]/.test(value)
  )
    return "/account";
  const path = new URL(value, window.location.origin);
  return path.origin === window.location.origin &&
    (path.pathname === "/account" ||
      path.pathname.startsWith("/account/") ||
      path.pathname === "/rental-request")
    ? path.pathname + path.search + path.hash
    : "/account";
}
