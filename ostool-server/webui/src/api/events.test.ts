import { mutateDtb } from "@/api/resources/dtbs";
import { afterEach, describe, it, expect, vi } from "vitest";
import { AdminStore } from "./events";
import * as client from "./transport/http";
import { accounts } from "./resources/accounts";
import type {
  AdminBoardSummary,
  BoardConfigResponse,
} from "@/types/api.generated";
afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.useRealTimers();
});
describe("management event projection", () => {
  it("advances filtered revisions without notifying the page or creating a gap", () => {
    const store = new AdminStore();
    store.apply({ kind: "snapshot", epoch: "e", revision: 1, data: {} });
    const listener = vi.fn();
    const unsubscribe = store.subscribe(listener);
    store.apply({ kind: "update", epoch: "e", revision: 2, data: {} });
    expect(listener).not.toHaveBeenCalled();
    store.apply({
      kind: "update",
      epoch: "e",
      revision: 3,
      data: { jobs: [] },
    });
    expect(store.get("jobs")).toEqual([]);
    expect(listener).toHaveBeenCalledTimes(1);
    unsubscribe();
  });
  it("waits for fresh data after reconnecting and preserves the previous projection", () => {
    const source = new (class extends EventTarget {
      onopen: ((event: Event) => void) | null = null;
      onerror: ((event: Event) => void) | null = null;
      close = vi.fn();
    })();
    vi.stubGlobal(
      "EventSource",
      Object.assign(
        vi.fn(function () {
          return source;
        }),
        { CLOSED: 2 },
      ),
    );
    const store = new AdminStore();
    store.connect();
    source.onopen?.(new Event("open"));
    expect(store.getConnection()).toBe("connecting");
    const snapshot = (epoch: string) =>
      source.dispatchEvent(
        new MessageEvent("snapshot", {
          data: JSON.stringify({
            epoch,
            revision: 1,
            kind: "snapshot",
            data: { boards: [] },
          }),
        }),
      );
    snapshot("first");
    expect(store.getConnection()).toBe("connected");
    const previous = store.get("boards");
    source.onerror?.(new Event("error"));
    expect(store.getConnection()).toBe("reconnecting");
    source.onopen?.(new Event("open"));
    expect(store.getConnection()).toBe("reconnecting");
    expect(store.get("boards")).toBe(previous);
    snapshot("recovered");
    expect(store.getConnection()).toBe("connected");
    store.disconnect();
  });
  it("retries an authentication outage without losing data and cancels retries on teardown", async () => {
    vi.useFakeTimers();
    class Source extends EventTarget {
      static CLOSED = 2;
      readyState = 1;
      onerror: (() => void) | null = null;
      close = vi.fn();
      constructor() {
        super();
        sources.push(this);
      }
    }
    const sources: Source[] = [];
    vi.stubGlobal("EventSource", Source);
    vi.spyOn(client, "isPublicEdition").mockReturnValue(true);
    vi.spyOn(client, "refreshAuth").mockRejectedValue(
      new client.ApiRequestError("restarting", "service_unavailable", 503),
    );
    const store = new AdminStore();
    store.connect();
    store.apply({
      epoch: "e",
      revision: 1,
      kind: "snapshot",
      data: { boards: [] },
    });
    const previous = store.get("boards");
    sources[0].dispatchEvent(new Event("auth-expired"));
    await vi.advanceTimersByTimeAsync(500);
    expect(store.getConnection()).toBe("reconnecting");
    expect(store.get("boards")).toBe(previous);
    await vi.advanceTimersByTimeAsync(500);
    expect(sources).toHaveLength(2);
    sources[1].dispatchEvent(
      new MessageEvent("snapshot", {
        data: JSON.stringify({
          epoch: "new",
          revision: 1,
          kind: "snapshot",
          data: { boards: [] },
        }),
      }),
    );
    expect(store.getConnection()).toBe("connected");
    sources[1].dispatchEvent(new Event("auth-expired"));
    await vi.advanceTimersByTimeAsync(500);
    store.disconnect();
    await vi.advanceTimersByTimeAsync(30000);
    expect(sources).toHaveLength(2);
  });

  it("reauthorizes a permanently closed stream and backs off before reconnecting", async () => {
    vi.useFakeTimers();
    const sources: EventTarget[] = [];
    class Source extends EventTarget {
      static CLOSED = 2;
      readyState = 2;
      onerror: (() => void) | null = null;
      close = vi.fn();
      constructor() {
        super();
        sources.push(this);
      }
    }
    vi.stubGlobal("EventSource", Source);
    vi.spyOn(client, "isPublicEdition").mockReturnValue(true);
    const me = vi.spyOn(accounts, "me").mockResolvedValue({
      id: "a",
      username: "admin",
      email: "admin@test.local",
      display_name: null,
      is_admin: true,
      permissions: [],
      role_id: "admin",
      can_access_admin: true,
      mfa_enrollment_required: false,
      allocation_policy: {
        board_types: [],
        max_concurrent_sessions: 1,
        max_duration_minutes: 60,
        min_available_minutes: 1,
      },
    });
    const store = new AdminStore();
    store.connect();
    (sources[0] as Source).onerror?.();
    await Promise.resolve();
    await Promise.resolve();
    expect(me).toHaveBeenCalledOnce();
    expect(sources).toHaveLength(1);
    vi.advanceTimersByTime(1000);
    expect(sources).toHaveLength(2);
    store.disconnect();
  });
  it("reconciles rows by ID, removes deleted rows, and preserves unchanged references", () => {
    const store = new AdminStore();
    const a = { id: "a", board_type: "arm" } as AdminBoardSummary,
      b = { id: "b" } as AdminBoardSummary;
    store.apply({
      epoch: "e",
      revision: 1,
      kind: "snapshot",
      data: { boards: [a, b] },
    });
    const original = store.get("boards")!;
    store.apply({
      epoch: "e",
      revision: 2,
      kind: "update",
      data: { boards: [{ ...a }] },
    });
    expect(store.get("boards")).toHaveLength(1);
    expect(store.get("boards")![0]).toBe(original[0]);
    store.apply({
      epoch: "e",
      revision: 1,
      kind: "update",
      data: { boards: [] },
    });
    expect(store.get("boards")).toHaveLength(1);
  });
  it("resets the subscription on a revision gap without clearing displayed data", () => {
    const store = new AdminStore();
    store.apply({
      epoch: "e",
      revision: 1,
      kind: "snapshot",
      data: { boards: [] },
    });
    const restart = vi.spyOn(store, "restart").mockImplementation(() => {});
    store.apply({
      epoch: "e",
      revision: 3,
      kind: "update",
      data: { boards: [{ id: "lost" } as AdminBoardSummary] },
    });
    expect(restart).toHaveBeenCalledOnce();
    expect(store.get("boards")).toEqual([]);
  });
  it("recovers with a new epoch snapshot and exposes per-topic errors without deleting last good data", () => {
    const store = new AdminStore();
    store.apply({
      epoch: "e",
      revision: 4,
      kind: "snapshot",
      data: { boards: [] },
    });
    store.apply({
      epoch: "new",
      revision: 1,
      kind: "snapshot",
      data: { boards: [{ id: "new" } as AdminBoardSummary] },
    });
    store.apply({
      epoch: "new",
      revision: 2,
      kind: "update",
      data: { boards: { error: "unavailable" } as never },
    });
    expect(store.get("boards")![0].id).toBe("new");
    expect(store.getErrors().boards).toBe("unavailable");
    store.apply({
      epoch: "new",
      revision: 3,
      kind: "update",
      data: { boards: [] },
    });
    expect(store.getErrors()).toEqual({});
  });
});

it("queries lease pages without reopening the stream or discarding data", () => {
  const fetch = vi.fn(() => new Promise<Response>(() => {}));
  vi.stubGlobal("fetch", fetch);
  const urls: string[] = [];
  const close = vi.fn();
  vi.stubGlobal(
    "EventSource",
    class extends EventTarget {
      close = close;
      onerror = null;
      constructor(url: string) {
        super();
        urls.push(url);
      }
    },
  );
  vi.spyOn(client, "isPublicEdition").mockReturnValue(false);
  const store = new AdminStore();
  store.setTopics(["session_history"]);
  store.connect();
  store.apply({
    epoch: "history",
    revision: 1,
    kind: "snapshot",
    data: { boards: [] },
  });
  const old = store.get("boards");
  store.setFilters("lease", {
    board: "device/one",
    q: "user_%",
    page: 2,
    page_size: 10,
  });
  expect(fetch).toHaveBeenCalledWith(
    "/api/v1/admin/session-history?board=device%2Fone&page=2&page_size=10&q=user_%25",
    expect.anything(),
  );
  expect(store.get("boards")).toBe(old);
  store.setFilters("lease", null);
  expect(close).not.toHaveBeenCalled();
  expect(urls).toEqual(["/api/v1/admin/events?topics=session_history"]);
  store.disconnect();
});

it("discards selected editor details when changing boards or leaving the editor", () => {
  const store = new AdminStore();
  store.setTopics(["boards"], "one");
  store.apply({
    epoch: "private",
    revision: 1,
    kind: "snapshot",
    data: {
      board_editor: {
        id: "one",
        board: {
          id: "one",
          reset_command: "private command",
        } as BoardConfigResponse,
      },
    },
  });
  expect(store.get("board_editor")?.board?.reset_command).toBe(
    "private command",
  );
  store.setTopics(["boards"], "two");
  expect(store.get("board_editor")).toBeUndefined();
  store.apply({
    epoch: "private",
    revision: 2,
    kind: "update",
    data: {
      board_editor: { id: "two", board: { id: "two" } as BoardConfigResponse },
    },
  });
  expect(store.get("board_editor")?.id).toBe("two");
  store.setTopics(["boards"]);
  expect(store.get("board_editor")).toBeUndefined();
});

describe("one event stream per page", () => {
  function setup(protocol = "http/1.1", initiallyHidden = false) {
    vi.useFakeTimers();
    vi.spyOn(client, "isPublicEdition").mockReturnValue(true);
    const visibility = vi.spyOn(document, "visibilityState", "get");
    visibility.mockReturnValue(initiallyHidden ? "hidden" : "visible");
    vi.stubGlobal("performance", {
      getEntriesByType: () => [{ nextHopProtocol: protocol }],
    });
    const sources: Source[] = [];
    class Source extends EventTarget {
      static CLOSED = 2;
      readyState = 2;
      close = vi.fn();
      onerror?: () => void;
      url: URL;
      constructor(url: string) {
        super();
        this.url = new URL(url, location.href);
        sources.push(this);
      }
    }
    vi.stubGlobal("EventSource", Source);
    const store = new AdminStore("site");
    store.connect();
    return {
      store,
      sources,
      show(visible: boolean) {
        visibility.mockReturnValue(visible ? "visible" : "hidden");
        document.dispatchEvent(new Event("visibilitychange"));
      },
    };
  }

  it("switches topics and the board editor in a single subscription", () => {
    const { store, sources } = setup();
    store.setScope("admin", "one");
    store.setTopics(["boards"]);
    const count = sources.length;
    store.setTopics(["boards", "dtbs"], "board A");
    store.setTopics(["dtbs", "boards"], "board A");
    expect(sources).toHaveLength(count + 1);
    const params = sources.at(-1)!.url.searchParams;
    expect(params.get("topics")).toBe("board_editor,boards,dtbs");
    expect(params.get("board_editor_id")).toBe("board A");
    store.disconnect();
  });

  it("loads each resource once when changing topics during a native retry", async () => {
    const requests: string[] = [];
    vi.stubGlobal("fetch", async (path: string) => {
      requests.push(path);
      return Response.json(path.endsWith("/site") ? {} : []);
    });
    const { store, sources } = setup();
    store.setScope("admin", "one");
    store.setTopics(["boards"]);
    const snapshot = {
      epoch: "a",
      revision: 1,
      kind: "snapshot" as const,
      data: {},
      invalidated: ["boards", "dtbs", "site"],
    };
    store.apply(snapshot);
    await vi.advanceTimersByTimeAsync(1);
    const previous = sources.at(-1)!;
    previous.readyState = 0;
    previous.onerror?.();
    expect(store.getConnection()).toBe("reconnecting");
    requests.length = 0;
    store.setTopics(["boards", "dtbs"]);
    expect(previous.close).toHaveBeenCalledOnce();
    expect(store.getConnection()).toBe("connecting");
    store.apply(snapshot);
    await vi.advanceTimersByTimeAsync(100);
    expect(requests.sort()).toEqual([
      "/api/v1/admin/boards",
      "/api/v1/admin/dtbs",
      "/api/v1/site",
    ]);
    store.disconnect();
  });

  it("releases HTTP/1.1 immediately and resumes once with the latest filters and a new snapshot", () => {
    const { store, sources, show } = setup();
    store.setScope("admin", "one");
    store.apply({
      epoch: "a",
      revision: 1,
      kind: "snapshot",
      data: { boards: [] },
    });
    const boards = store.get("boards");
    show(false);
    expect(sources[1].close).toHaveBeenCalledOnce();
    store.setTopics(["boards", "site"], "two");
    expect(sources).toHaveLength(2);
    show(true);
    window.dispatchEvent(new Event("pageshow"));
    expect(sources).toHaveLength(3);
    expect(sources[2].url.searchParams.get("topics")).toBe(
      "board_editor,boards,site",
    );
    expect(sources[2].url.searchParams.get("board_editor_id")).toBe("two");
    expect(store.get("boards")).toBe(boards);
    expect(store.getConnection()).toBe("connecting");
    sources[1].dispatchEvent(new MessageEvent("snapshot", { data: "invalid" }));
    expect(sources).toHaveLength(3);
    store.apply({
      epoch: "b",
      revision: 10,
      kind: "snapshot",
      data: { boards: [] },
    });
    expect(store.getConnection()).toBe("connected");
    store.disconnect();
  });

  it("does not open background tabs, retry while hidden or resume after unmount", () => {
    const { store, sources, show } = setup("http/1.1", true);
    expect(sources).toHaveLength(0);
    show(true);
    sources[0].onerror?.();
    show(false);
    vi.advanceTimersByTime(60000);
    expect(sources).toHaveLength(1);
    store.disconnect();
    show(true);
    window.dispatchEvent(new Event("pageshow"));
    expect(sources).toHaveLength(1);
  });

  it.each(["h2", "h3"])(
    "allows quick switches on %s but always closes on pagehide",
    (protocol) => {
      const { store, sources, show } = setup(protocol);
      show(false);
      vi.advanceTimersByTime(10000);
      show(true);
      vi.advanceTimersByTime(10000);
      expect(sources[0].close).not.toHaveBeenCalled();
      show(false);
      vi.advanceTimersByTime(15000);
      expect(sources[0].close).toHaveBeenCalledOnce();
      show(true);
      window.dispatchEvent(new Event("pagehide"));
      expect(sources[1].close).toHaveBeenCalledOnce();
      window.dispatchEvent(new Event("pageshow"));
      expect(sources).toHaveLength(3);
      store.disconnect();
    },
  );

  it("replaces the public stream on login and removes personal data on logout", () => {
    const { store, sources } = setup();
    store.setScope("account", "one");
    store.setSecurity(true);
    expect(sources[2].url.pathname).toBe("/api/v1/account/events");
    expect(sources[2].url.searchParams.get("include_site")).toBe("1");
    expect(sources[2].url.searchParams.get("include_security")).toBe("1");
    store.apply({
      epoch: "a",
      revision: 1,
      kind: "snapshot",
      data: { security_sessions: { sessions: [] }, personal_tokens: [] },
    });
    store.setScope("account", "one");
    expect(sources).toHaveLength(3);
    store.setSecurity(false);
    expect(store.get("security_sessions")).toBeUndefined();
    expect(sources[3].url.searchParams.has("include_security")).toBe(false);
    store.setScope("site");
    expect(store.get("personal_tokens")).toBeUndefined();
    expect(sources[4].url.pathname).toBe("/api/v1/site/events");
    for (const source of sources.slice(0, -1))
      expect(source.close).toHaveBeenCalledOnce();
    store.disconnect();
  });
});

describe("DTB mutation responses", () => {
  const file = {
    name: "a.dtb",
    disabled: false,
    size: 3,
    updated_at: "2026-12-01T00:00:00Z",
    relative_tftp_path_template: "boot/dtb/a.dtb",
  };
  it("updates the current list without waiting for SSE or consuming its revision", async () => {
    const store = new AdminStore();
    store.apply({
      epoch: "e",
      revision: 1,
      kind: "snapshot",
      data: { dtbs: [] },
    });
    await mutateDtb(store, file.name, async () => file);
    expect(store.get("dtbs")).toEqual([file]);
    const renamed = { ...file, name: "b.dtb" };
    await mutateDtb(store, file.name, async () => renamed);
    expect(store.get("dtbs")).toEqual([renamed]);
    store.apply({
      epoch: "e",
      revision: 2,
      kind: "update",
      data: { dtbs: [renamed] },
    });
    expect(store.get("dtbs")?.[0]).toBe(renamed);
    await mutateDtb(store, renamed.name, async () => null);
    expect(store.get("dtbs")).toEqual([]);
  });
  it("keeps newer pushes and leaves failures untouched", async () => {
    const store = new AdminStore();
    store.apply({
      epoch: "e",
      revision: 1,
      kind: "snapshot",
      data: { dtbs: [file] },
    });
    const pending = mutateDtb(store, file.name, async () => ({
      ...file,
      size: 4,
    }));
    store.apply({
      epoch: "e",
      revision: 2,
      kind: "update",
      data: { dtbs: [{ ...file, size: 5 }] },
    });
    await pending;
    expect(store.get("dtbs")?.[0].size).toBe(5);
    await expect(
      mutateDtb(store, file.name, async () => {
        throw new Error("cancelled");
      }),
    ).rejects.toThrow("cancelled");
    expect(store.get("dtbs")?.[0].size).toBe(5);
  });
});

async function studioStore() {
  const meta = document.createElement("meta");
  meta.name = "ostool-studio";
  document.head.appendChild(meta);
  vi.resetModules();
  try {
    const { AdminStore } = await import("./events");
    return new AdminStore("admin", {});
  } finally {
    meta.remove();
    vi.resetModules();
  }
}

it("backs off Studio retries, resumes the last event and stops on expiry", async () => {
  vi.useFakeTimers();

  const snapshot = {
    kind: "snapshot",
    epoch: "e",
    revision: 1,
    data: { boards: [] },
  };
  const fetch = vi
    .fn<typeof globalThis.fetch>()
    .mockResolvedValueOnce(
      new Response(`id: e:1\r\ndata: ${JSON.stringify(snapshot)}\r\n\r\n`),
    )
    .mockRejectedValueOnce(new Error("offline"))
    .mockResolvedValueOnce(new Response(null, { status: 401 }));
  vi.stubGlobal("fetch", fetch);
  const store = await studioStore();
  try {
    store.connect();
    await vi.advanceTimersByTimeAsync(999);
    expect(store.get("boards")).toEqual([]);
    expect(store.getConnection()).toBe("reconnecting");
    expect(fetch).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(2000);
    expect(fetch).toHaveBeenCalledTimes(2);
    await vi.advanceTimersByTimeAsync(30001);
    expect(fetch).toHaveBeenCalledTimes(3);
    for (const [, options] of fetch.mock.calls.slice(1))
      expect(new Headers(options?.headers).get("last-event-id")).toBe("e:1");
    expect(store.getConnection()).toBe("expired");
    expect(store.get("boards")).toBeUndefined();
  } finally {
    store.disconnect();
  }
});

it("drops a pending Studio cursor when filters change and handles in-stream expiry", async () => {
  vi.useFakeTimers();
  const store = await studioStore();
  const fetch = vi
    .fn<typeof globalThis.fetch>()
    .mockResolvedValueOnce(
      new Response(
        'id: e:1\ndata: {"kind":"snapshot","epoch":"e","revision":1,"data":{}}\n\n',
      ),
    )
    .mockResolvedValueOnce(
      new Response("event: auth-expired\ndata: reauthenticate\n\n"),
    );
  vi.stubGlobal("fetch", fetch);
  try {
    store.connect();
    await vi.advanceTimersByTimeAsync(100);
    expect(store.getConnection()).toBe("reconnecting");
    store.setTopics([]);
    await vi.advanceTimersByTimeAsync(30000);
    expect(fetch).toHaveBeenCalledTimes(2);
    expect(
      new Headers(fetch.mock.calls[1][1]?.headers).has("last-event-id"),
    ).toBe(false);
    expect(store.getConnection()).toBe("expired");
  } finally {
    store.disconnect();
  }
});

it("sends Studio filters and bearer credentials, aborts old streams and stops on expired credentials", async () => {
  const streams: { url: string; signal: AbortSignal; headers: Headers }[] = [];
  vi.stubGlobal("sessionStorage", { getItem: () => "tab-proof" });
  vi.stubGlobal(
    "fetch",
    vi.fn((url: string, options: RequestInit) => {
      if (url.includes("/admin/events")) {
        streams.push({
          url,
          signal: options.signal!,
          headers: new Headers(options.headers),
        });
        if (streams.length === 2)
          return Promise.resolve(new Response(null, { status: 401 }));
      }
      return new Promise<Response>(() => {});
    }),
  );
  const admin = await studioStore();
  admin.setTopics(["boards"], "first");
  admin.connect();
  try {
    expect(streams[0].headers.get("authorization")).toBe("Bearer tab-proof");
    expect(streams[0].url).toBe(
      "/api/v1/admin/events?topics=board_editor%2Cboards&board_editor_id=first",
    );
    admin.apply({
      epoch: "local",
      revision: 1,
      kind: "snapshot",
      data: { boards: [] },
    });
    admin.setTopics(["boards"], "second");
    expect(streams[0].signal.aborted).toBe(true);
    expect(streams[1].url).toContain("board_editor_id=second");
    await vi.waitFor(() => expect(admin.getConnection()).toBe("expired"));
    expect(streams[1].signal.aborted).toBe(true);
    expect(admin.get("boards")).toBeUndefined();
  } finally {
    admin.disconnect();
  }
});
