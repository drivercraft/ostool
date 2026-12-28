import { afterEach, describe, expect, it, vi } from "vitest";
import { api } from "@/api/resources";
import { clearBrowserSession, notifyAuthChanged } from "@/auth-session";
import {
  sessionSignalKey,
  safeAdminRedirect,
  safeWebsiteRedirect,
} from "./auth-session";

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
  vi.unstubAllGlobals();
  window.history.replaceState({}, "", "/");
});
describe("independent browser sessions", () => {
  it("admin login and logout leave the website session valid", async () => {
    window.history.replaceState({}, "", "/login");
    notifyAuthChanged();
    const website = localStorage.getItem(sessionSignalKey("website"));
    window.history.replaceState({}, "", "/qcl/login");
    notifyAuthChanged();
    const fetch = vi
      .fn()
      .mockResolvedValue(new Response(null, { status: 204 }));
    vi.stubGlobal("fetch", fetch);
    await api.logout();
    expect(fetch.mock.calls[0][0]).toBe("/api/v1/auth/logout");
    expect(
      new Headers(fetch.mock.calls[0][1].headers).get("x-ostool-surface"),
    ).toBe("admin");
    expect(fetch.mock.calls[0][1].body).toBeUndefined();
    expect(localStorage.getItem(sessionSignalKey("admin"))).toBeNull();
    expect(localStorage.getItem(sessionSignalKey("website"))).toBe(website);
    notifyAuthChanged();
    const admin = localStorage.getItem(sessionSignalKey("admin"));
    window.history.replaceState({}, "", "/account");
    clearBrowserSession();
    expect(localStorage.getItem(sessionSignalKey("admin"))).toBe(admin);
    expect(localStorage.getItem(sessionSignalKey("website"))).toBeNull();
    expect(
      Object.keys(localStorage).some((key) =>
        /access_token|refresh_token/.test(key),
      ),
    ).toBe(false);
  });
  it.each(["website", "admin"] as const)(
    "keeps %s login and logout events when storage is full",
    (surface) => {
      window.history.replaceState(
        {},
        "",
        surface === "admin" ? "/qcl/login" : "/login",
      );
      const changed = vi.fn();
      const event = surface === "admin" ? "ostool:admin-auth" : "ostool:auth";
      window.addEventListener(event, changed);
      try {
        vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
          throw new DOMException("quota", "QuotaExceededError");
        });
        notifyAuthChanged();
        expect(changed).toHaveBeenCalledTimes(1);
        expect(localStorage.getItem(sessionSignalKey(surface))).toBeNull();
        clearBrowserSession();
        clearBrowserSession();
        expect(changed).toHaveBeenCalledTimes(2);
      } finally {
        window.removeEventListener(event, changed);
      }
    },
  );
  it("backend redirects stay within backend routes", () => {
    for (const value of [
      null,
      "https://example.com",
      "//example.com",
      "/account",
      "/qcl/../account",
      "/qcl/login?redirect=/qcl/login",
      "/qcl/\\example.com",
    ]) {
      expect(safeAdminRedirect(value)).toBe("/qcl/overview");
    }
    expect(safeAdminRedirect("/qcl/boards/demo?view=details")).toBe(
      "/qcl/boards/demo?view=details",
    );
  });
});

it("website login preserves application selection and rejects external or escaped paths", () => {
  expect(safeWebsiteRedirect("/rental-request?board=rk%20board%2F1")).toBe(
    "/rental-request?board=rk%20board%2F1",
  );
  expect(safeWebsiteRedirect("/account/requests?page=2")).toBe(
    "/account/requests?page=2",
  );
  for (const value of [
    null,
    "https://example.com",
    "//example.com",
    "/rental-request/../qcl",
    "/account/../qcl",
    "/accounting",
    "/rental-request-elsewhere",
    "/account/\\example.com",
  ]) {
    expect(safeWebsiteRedirect(value)).toBe("/account");
  }
});
