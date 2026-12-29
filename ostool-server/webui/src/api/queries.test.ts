import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { mutateDtb } from "./resources/dtbs";
import { boardSaved } from "@/api/resources/boards";
import { afterEach, expect, it, vi } from "vitest";
import { AdminStore } from "./events";
import { api } from "@/api/resources";
import * as events from "./events";

class TestStream extends EventTarget {
  close() {}
}

const stores: AdminStore[] = [];
function setup(scope: "admin" | "account" = "admin") {
  vi.useFakeTimers();
  vi.stubGlobal("EventSource", undefined);
  const store = new AdminStore(scope, {
    site: true,
    device_connections: true,
    device_documents: true,
  });
  vi.spyOn(events, "pageEvents").mockReturnValue(store);
  stores.push(store);
  return store;
}
afterEach(() => {
  stores.splice(0).forEach((store) => store.disconnect());
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

it("loads ordinary and live resources with SSE unavailable and refreshes only the affected page after a write", async () => {
  const store = setup();
  const requests: string[] = [];
  vi.stubGlobal("fetch", async (path: string, init: RequestInit) => {
    requests.push(path);
    if (init.method === "DELETE") return new Response(null, { status: 204 });
    if (path.endsWith("/dtbs")) return Response.json([{ name: "board.dtb" }]);
    if (path.includes("/live?")) return Response.json({ runtimes: {} });
    return Response.json({});
  });
  store.setTopics(["dtbs", "runtimes", "listing", "site"]);
  store.setFilters("listing", { view: "rentals", q: "a b", page: 2 });
  store.connect();
  await vi.advanceTimersByTimeAsync(1);
  expect(store.getConnection()).toBe("reconnecting");
  expect(store.get("dtbs")?.[0].name).toBe("board.dtb");
  expect(store.get("runtimes")).toEqual({});
  expect(requests).toContain("/api/v1/admin/rentals?page=2&q=a+b");
  requests.length = 0;
  await api.cancelRental("123");
  await vi.advanceTimersByTimeAsync(100);
  expect(requests).toEqual([
    "/api/v1/admin/rentals/123",
    "/api/v1/admin/rentals?page=2&q=a+b",
  ]);
});

it("keeps the stream across page changes, ignores late responses and coalesces notifications", async () => {
  const store = setup();
  const streams: string[] = [];
  vi.stubGlobal(
    "EventSource",
    class extends EventTarget {
      constructor(url: string) {
        super();
        streams.push(url);
      }
      close() {}
    },
  );
  let resolve!: (r: Response) => void;
  let old!: AbortSignal;
  const requests: string[] = [];
  vi.stubGlobal("fetch", async (path: string, init: RequestInit) => {
    requests.push(path);
    if (path.includes("page=1")) {
      old = init.signal!;
      return new Promise<Response>((done) => {
        resolve = done;
      });
    }
    return Response.json({ page: 2 });
  });
  store.setTopics(["listing", "roles"]);
  store.setFilters("listing", { view: "users", page: 1, q: "private-filter" });
  store.connect();
  store.apply({ kind: "snapshot", epoch: "test", revision: 1, data: {} });
  store.setFilters("listing", { view: "users", page: 2, q: "private-filter" });
  expect(old.aborted).toBe(true);
  resolve(Response.json({ page: 1 }));
  await vi.advanceTimersByTimeAsync(10);
  expect(store.get("listing")?.page).toBe(2);
  expect(streams).toHaveLength(1);
  expect(streams[0]).toContain("list_view=users");
  expect(streams[0]).not.toContain("private-filter");
  requests.length = 0;
  for (const revision of [2, 3, 4])
    store.apply({
      kind: "update",
      epoch: "test",
      revision,
      data: {},
      invalidated: ["listing"],
    });
  await vi.advanceTimersByTimeAsync(100);
  expect(requests).toEqual(["/api/v1/admin/users?page=2&q=private-filter"]);
});

it.each([
  [2, true, true],
  [0, true, true],
  [2, false, true],
  [2, false, false],
] as const)(
  "keeps the saved board and confirms concurrent credential revision %i (SSE %s, concurrent read %s)",
  async (revision, connected, concurrentRead) => {
    const store = setup();
    if (connected) vi.stubGlobal("EventSource", TestStream);
    const board = {
      id: "demo",
      incarnation: "A",
      revision: 1,
      board_type: "before",
    };
    const connection = (revision: number) => ({
      board_id: board.id,
      incarnation: board.incarnation,
      revision,
    });
    const reads: ReturnType<typeof pendingRead>[] = [];
    const put = pendingRead();
    let boards = 0;
    vi.stubGlobal("fetch", async (path: string, init: RequestInit) => {
      if (init.method === "PUT") return put.response;
      if (path.endsWith("/boards/demo")) {
        boards++;
        return Response.json(board);
      }
      if (!path.endsWith("/device-connection")) return Response.json({});
      const read = pendingRead(init.signal!);
      reads.push(read);
      if (reads.length === 1) read.finish(connection(1));
      return read.response;
    });
    store.setTopics([], board.id);
    store.connect();
    store.apply({ kind: "snapshot", epoch: "e", revision: 1, data: {} });
    await vi.advanceTimersByTimeAsync(1);
    const editor = store.get("board_editor")!;
    const previous = editor.board!;
    const write = api.updateBoard(board.id, {
      expected_revision: previous.revision,
      expected_incarnation: previous.incarnation,
      board_type: "after",
      power_management: { kind: "manual" },
      boot: { kind: "uboot" },
    });
    await vi.advanceTimersByTimeAsync(1);
    if (concurrentRead)
      store.apply({
        kind: "update",
        epoch: "e",
        revision: 2,
        data: {},
        invalidated: ["board_editor"],
      });
    await vi.advanceTimersByTimeAsync(1);
    const count = concurrentRead ? 2 : 1;
    expect(reads).toHaveLength(count);
    put.finish({ ...board, revision: 2, board_type: "after" });
    const saved = await write;
    boardSaved(store, previous, saved);
    expect(store.get("board_editor")).toEqual({ ...editor, board: saved });
    await vi.advanceTimersByTimeAsync(1);
    expect(reads).toHaveLength(count + 1);
    expect(boards).toBe(count + 1);
    if (concurrentRead) expect(reads[1].signal.aborted).toBe(true);
    reads[count].finish(connection(revision));
    if (concurrentRead) reads[1].finish(connection(1));
    await vi.advanceTimersByTimeAsync(1);
    boardSaved(store, previous, previous);
    expect(store.get("board_editor")).toEqual({
      ...editor,
      board: saved,
      device_connection: connection(revision),
    });
  },
);

it("does not overwrite newer live data with a delayed bootstrap response", async () => {
  const store = setup();
  let resolve!: (r: Response) => void;
  vi.stubGlobal("fetch", async (path: string) =>
    path.includes("/live?")
      ? new Promise<Response>((done) => {
          resolve = done;
        })
      : Response.json({}),
  );
  store.setTopics(["runtimes", "sessions"]);
  store.connect();
  store.apply({
    kind: "snapshot",
    epoch: "test",
    revision: 1,
    data: { runtimes: {} },
  });
  resolve(Response.json({ runtimes: { old: {} }, sessions: [] }));
  await vi.advanceTimersByTimeAsync(5);
  expect(store.get("runtimes")).toEqual({});
  expect(store.get("sessions")).toEqual([]);
});

it("scopes availability and rental requests to the member and drops private data on logout", async () => {
  const store = setup("account");
  const requests: string[] = [];
  vi.stubGlobal("fetch", async (path: string) => {
    requests.push(path);
    if (path.includes("availability"))
      return Response.json({ items: [], query: { board: "a" } });
    if (path.endsWith("/account"))
      return Response.json({
        profile: { id: "me" },
        personal_tokens: [{ name: "private" }],
      });
    return Response.json({});
  });
  store.setFilters("editor", { board: "a" });
  store.setFilters("listing", { view: "rental_requests", page: 1 });
  store.connect();
  await vi.advanceTimersByTimeAsync(10);
  expect(requests).toContain("/api/v1/account/rental-requests?page=1");
  expect(store.get("availability_query")).toEqual({ board: "a" });
  expect(store.get("personal_tokens")?.[0].name).toBe("private");
  store.setScope("site");
  expect(store.get("personal_tokens")).toBeUndefined();
  expect(store.get("availability")).toBeUndefined();
});

it("skips the live GET when the stream has provided the requested snapshot", async () => {
  const store = setup();
  vi.stubGlobal("EventSource", TestStream);
  const paths: string[] = [];
  vi.stubGlobal("fetch", async (path: string) => {
    paths.push(path);
    return Response.json({});
  });
  store.setTopics(["runtimes", "sessions"]);
  store.connect();
  store.apply({
    kind: "snapshot",
    epoch: "test",
    revision: 1,
    data: { runtimes: {}, sessions: [] },
  });
  await vi.advanceTimersByTimeAsync(500);
  expect(paths).toEqual(["/api/v1/site"]);
  store.setTopics(["runtimes", "power_actions"]);
  await vi.advanceTimersByTimeAsync(500);
  expect(paths.at(-1)).toBe(
    "/api/v1/admin/live?topics=power_actions%2Cruntimes",
  );
});

it("reads public document summaries only while the catalog needs them", async () => {
  const store = setup("account");
  const paths: string[] = [];
  vi.stubGlobal("fetch", async (path: string) => {
    paths.push(path);
    return Response.json({});
  });
  store.watchPublic("device_catalog");
  store.connect();
  expect(paths).toContain("/api/v1/site/devices");
  expect(paths).not.toContain("/api/v1/site/device-documents");
  const stop = store.watchPublic("device_documents");
  await vi.advanceTimersByTimeAsync(10);
  stop();
  store.apply({
    kind: "snapshot",
    epoch: "server",
    revision: 2,
    data: {},
    invalidated: ["device_documents", "profile"],
  });
  await vi.advanceTimersByTimeAsync(100);
  expect(
    paths.filter((path) => path.endsWith("device-documents")),
  ).toHaveLength(1);
  expect(paths.filter((path) => path.endsWith("account"))).toHaveLength(2);
});

it("revalidates REST queries on a reconnect snapshot without reloading live data", async () => {
  const store = setup();
  const paths: string[] = [];
  vi.stubGlobal("fetch", async (path: string) => {
    paths.push(path);
    return Response.json({});
  });
  store.setTopics(["sessions", "dtbs"]);
  store.connect();
  await vi.advanceTimersByTimeAsync(10);
  paths.length = 0;
  store.apply({
    kind: "snapshot",
    epoch: "new",
    revision: 7,
    data: { sessions: [] },
    invalidated: ["dtbs"],
  });
  await vi.advanceTimersByTimeAsync(100);
  expect(paths).toEqual(["/api/v1/admin/dtbs"]);
});

it("refreshes active REST data on a replay gap and skips inactive topics", async () => {
  const store = setup();
  vi.stubGlobal("EventSource", TestStream);
  const paths: string[] = [];
  vi.stubGlobal("fetch", async (path: string) => {
    paths.push(path);
    return Response.json([]);
  });
  const snapshot = (revision: number) =>
    store.apply({
      kind: "snapshot",
      epoch: "test",
      revision,
      data: {},
      invalidated: ["dtbs", "roles"],
    });
  store.setTopics(["dtbs"]);
  store.connect();
  snapshot(1);
  await vi.advanceTimersByTimeAsync(100);
  expect(paths).toEqual([
    "/api/v1/site",
    "/api/v1/admin/dtbs",
    "/api/v1/admin/dtbs",
  ]);
  paths.length = 0;
  snapshot(300);
  await vi.advanceTimersByTimeAsync(100);
  expect(paths).toEqual(["/api/v1/admin/dtbs"]);
  paths.length = 0;
  store.setTopics(["roles"]);
  snapshot(301);
  await vi.advanceTimersByTimeAsync(100);
  expect(paths).toEqual(["/api/v1/admin/roles", "/api/v1/admin/roles"]);
});

it.each([
  ["same cursor", "e", 1, 2, 1],
  ["missed update", "e", 2, 3, 2],
  ["server restart", "next", 1, 3, 2],
] as const)(
  "rechecks retained and new queries only across a cursor gap (%s)",
  async (_, epoch, revision, dtbReads, boardReads) => {
    const store = setup();
    vi.stubGlobal("EventSource", TestStream);
    const paths: string[] = [];
    vi.stubGlobal("fetch", async (path: string) => {
      paths.push(path);
      if (path.endsWith("/dtbs"))
        return Response.json([
          { name: paths.filter((p) => p === path).length + ".dtb" },
        ]);
      return Response.json([]);
    });
    store.setTopics(["dtbs"]);
    store.connect();
    store.apply({
      kind: "snapshot",
      epoch: "e",
      revision: 1,
      data: {},
      invalidated: ["dtbs"],
    });
    await vi.advanceTimersByTimeAsync(1);
    store.setTopics(["dtbs", "boards"]);
    store.apply({
      kind: "snapshot",
      epoch,
      revision,
      data: {},
      invalidated: ["dtbs", "boards"],
    });
    await vi.advanceTimersByTimeAsync(1);
    expect(store.get("dtbs")?.[0].name).toBe(dtbReads + ".dtb");
    expect(paths.filter((p) => p.endsWith("/boards"))).toHaveLength(boardReads);
    expect(paths).toHaveLength(1 + dtbReads + boardReads);
  },
);

function pendingRead(signal = new AbortController().signal) {
  let finish!: (value: unknown) => void;
  const response = new Promise<Response>((resolve) => {
    // Model a transport that delivers the response even after abort.
    finish = (value) => resolve(Response.json(value));
  });
  return { signal, response, finish };
}

it.each([
  ["initial", "before snapshot"],
  ["initial", "after refresh"],
  ["added", "before snapshot"],
  ["added", "after refresh"],
] as const)(
  "rechecks an invalidated %s subscription once when the old GET finishes %s",
  async (entry, timing) => {
    const store = setup();
    vi.stubGlobal("EventSource", TestStream);
    const reads: ReturnType<typeof pendingRead>[] = [];
    vi.stubGlobal("fetch", async (path: string, init: RequestInit) => {
      if (!path.endsWith("/dtbs")) return Response.json([]);
      const read = pendingRead(init.signal!);
      reads.push(read);
      if (reads.length > 1) read.finish([{ name: "B.dtb" }]);
      return read.response;
    });
    store.setTopics(entry === "initial" ? ["dtbs"] : ["boards"]);
    store.connect();
    if (entry === "added") {
      store.apply({ kind: "snapshot", epoch: "e", revision: 1, data: {} });
      store.setTopics(["boards", "dtbs"]);
    }
    expect(reads).toHaveLength(1);
    if (timing === "before snapshot") {
      reads[0].finish([{ name: "A.dtb" }]);
      await vi.advanceTimersByTimeAsync(1);
      expect(store.get("dtbs")?.[0].name).toBe("A.dtb");
    }
    store.apply({
      kind: "snapshot",
      epoch: "e",
      revision: 2,
      data: {},
      invalidated: ["dtbs"],
    });
    await vi.advanceTimersByTimeAsync(1);
    if (timing === "after refresh") {
      expect(store.get("dtbs")?.[0].name).toBe("B.dtb");
      reads[0].finish([{ name: "A.dtb" }]);
      await vi.advanceTimersByTimeAsync(1);
    }
    expect(store.get("dtbs")?.[0].name).toBe("B.dtb");
    expect(reads).toHaveLength(2);
    expect(reads[0].signal.aborted).toBe(timing === "after refresh");
  },
);

it("reads after the last invalidation during both initial and cached GETs", async () => {
  const store = setup();
  const reads: ReturnType<typeof pendingRead>[] = [];
  const other: string[] = [];
  vi.stubGlobal("fetch", async (path: string, init: RequestInit) => {
    if (!path.endsWith("/dtbs")) {
      other.push(path);
      return Response.json([]);
    }
    const read = pendingRead(init.signal!);
    reads.push(read);
    return read.response;
  });
  store.setTopics(["dtbs", "boards"]);
  store.connect();
  store.apply({ kind: "snapshot", epoch: "e", revision: 1, data: {} });
  const invalidate = (revision: number) =>
    store.apply({
      kind: "update",
      epoch: "e",
      revision,
      data: {},
      invalidated: ["dtbs"],
    });
  for (const revision of [2, 3, 4]) invalidate(revision);
  await vi.advanceTimersByTimeAsync(1);
  expect(reads).toHaveLength(2);
  expect(reads[0].signal.aborted).toBe(true);
  invalidate(5);
  await vi.advanceTimersByTimeAsync(1);
  expect(reads).toHaveLength(3);
  expect(reads[1].signal.aborted).toBe(true);
  reads[2].finish([{ name: "latest.dtb" }]);
  reads[1].finish([]);
  reads[0].finish([]);
  await vi.advanceTimersByTimeAsync(1);
  expect(store.get("dtbs")?.[0].name).toBe("latest.dtb");

  store.refresh(["dtbs"]);
  await vi.advanceTimersByTimeAsync(1);
  invalidate(6);
  await vi.advanceTimersByTimeAsync(1);
  expect(reads).toHaveLength(5);
  expect(reads[3].signal.aborted).toBe(true);
  expect(store.get("dtbs")?.[0].name).toBe("latest.dtb");
  reads[4].finish([{ name: "final.dtb" }]);
  reads[3].finish([]);
  await vi.advanceTimersByTimeAsync(1);
  expect(store.get("dtbs")?.[0].name).toBe("final.dtb");
  expect(other).toEqual(["/api/v1/site", "/api/v1/admin/boards"]);
});

it.each(["push", "filter", "login"])(
  "does not restart an invalidated key after a %s during cancellation",
  async (change) => {
    const store = setup();
    const paths: string[] = [];
    vi.stubGlobal("fetch", async (path: string, init: RequestInit) => {
      if (!path.includes("users?")) return Response.json({});
      paths.push(path);
      return path.includes("page=1")
        ? pendingRead(init.signal!).response
        : Response.json({ page: 2 });
    });
    store.setScope("admin", "same");
    store.setTopics(["listing"]);
    store.setFilters("listing", { view: "users", page: 1 });
    store.connect();
    store.apply({ kind: "snapshot", epoch: "one", revision: 1, data: {} });
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    const cancel = store.client.cancelQueries.bind(store.client);
    const cancelled = vi
      .spyOn(store.client, "cancelQueries")
      .mockImplementationOnce(async (...args) => {
        await cancel(...args);
        await gate;
      });
    store.refresh(["listing"]);
    await vi.advanceTimersByTimeAsync(1);
    expect(cancelled).toHaveBeenCalledTimes(1);
    if (change === "filter")
      store.setFilters("listing", { view: "users", page: 2 });
    if (change === "login") {
      store.setScope("site");
      store.setScope("admin", "same");
      store.setTopics(["listing"]);
      store.setFilters("listing", { view: "users", page: 2 });
    }
    if (change === "push")
      store.apply({
        kind: "update",
        epoch: "one",
        revision: 2,
        data: { listing: { page: 1 } as events.Resources["listing"] },
        invalidated: ["listing"],
      });
    release();
    await vi.advanceTimersByTimeAsync(1);
    expect(store.get("listing")?.page).toBe(change === "push" ? 1 : 2);
    expect(paths).toHaveLength(change === "push" ? 1 : 2);
  },
);

it("reads only uncovered live fields when a push also invalidates the aggregate", async () => {
  const store = setup();
  const paths: string[] = [];
  vi.stubGlobal("fetch", async (path: string) => {
    if (path.includes("/live?")) paths.push(path);
    return Response.json({ sessions: [], runtimes: { old: {} } });
  });
  store.setTopics(["sessions", "runtimes"]);
  store.connect();
  await vi.advanceTimersByTimeAsync(1);
  store.apply({ kind: "snapshot", epoch: "e", revision: 1, data: {} });
  store.apply({
    kind: "update",
    epoch: "e",
    revision: 2,
    data: { runtimes: {} },
    invalidated: ["sessions", "runtimes"],
  });
  await vi.advanceTimersByTimeAsync(1);
  expect(paths.slice(1)).toEqual(["/api/v1/admin/live?topics=sessions"]);
  expect(store.get("runtimes")).toEqual({});
});

it.each([
  [{ site: false, device_connections: false }, ["/api/v1/admin/boards/demo"]],
  [
    { site: true, device_connections: false },
    ["/api/v1/site", "/api/v1/admin/boards/demo"],
  ],
  [
    { site: false, device_connections: true },
    [
      "/api/v1/admin/boards/demo",
      "/api/v1/admin/boards/demo/device-connection",
    ],
  ],
] as const)(
  "loads site and connection resources independently for %o",
  async (capabilities, expected) => {
    vi.useFakeTimers();
    vi.stubGlobal("EventSource", undefined);
    const store = new AdminStore("admin", capabilities);
    vi.spyOn(events, "pageEvents").mockReturnValue(store);
    stores.push(store);
    const requests: string[] = [];
    vi.stubGlobal("fetch", async (path: string) => {
      requests.push(path);
      return Response.json(
        path.endsWith("device-connection")
          ? { board_id: "demo", incarnation: "a" }
          : { id: "demo", incarnation: "a", notes: "editor only" },
      );
    });
    store.setTopics([], "demo");
    store.connect();
    await vi.advanceTimersByTimeAsync(1);
    expect(requests).toEqual(expected);
    expect(store.get("board_editor")?.board?.notes).toBe("editor only");
    store.setTopics([]);
    expect(store.get("board_editor")).toBeUndefined();
  },
);

it.each([false, true])(
  "refreshes only the current history page after deletion and replay gaps (site=%s)",
  async (site) => {
    const store = setup();
    store.capabilities = { site, session_history: true };
    const requests: string[] = [];
    vi.stubGlobal("fetch", async (path: string, init: RequestInit) => {
      requests.push(path);
      if (init.method === "DELETE") return new Response(null, { status: 204 });
      return Response.json({ page: 2, items: [] });
    });
    store.setTopics(["session_history", "dtbs"]);
    store.setFilters("lease", { page: 2, board: "test board" });
    store.connect();
    store.apply({ kind: "snapshot", epoch: "test", revision: 1, data: {} });
    await vi.advanceTimersByTimeAsync(10);
    const current = requests.find((path) =>
      path.includes("/session-history?"),
    )!;
    expect(current).toContain("page=2");
    expect(current).toContain("board=test+board");
    requests.length = 0;
    await api.deleteSessionHistory("ended");
    await vi.advanceTimersByTimeAsync(100);
    expect(requests).toEqual(["/api/v1/admin/session-history/ended", current]);
    requests.length = 0;
    store.apply({
      kind: "snapshot",
      epoch: "test",
      revision: 5,
      data: {},
      invalidated: ["session_history"],
    });
    await vi.advanceTimersByTimeAsync(100);
    expect(requests).toEqual([current]);
    expect(store.get("session_history")?.page).toBe(2);
  },
);

it("distinguishes missing credentials, a failed refresh and deletion of the primary board", async () => {
  const store = setup();
  let status = 200;
  vi.stubGlobal("fetch", async (path: string) => {
    if (path.endsWith("/device-connection"))
      return Response.json({
        board_id: "demo",
        incarnation: "a",
        revision: 0,
        configured: false,
      });
    if (path.endsWith("/boards/demo")) {
      if (status === 0) throw new TypeError("offline");
      return Response.json({ id: "demo", incarnation: "a" }, { status });
    }
    return Response.json({});
  });
  store.setTopics([], "demo");
  store.connect();
  await vi.advanceTimersByTimeAsync(1);
  const snapshot = store.get("board_editor");
  expect(snapshot).toEqual({
    id: "demo",
    board: { id: "demo", incarnation: "a" },
    device_connection: {
      board_id: "demo",
      incarnation: "a",
      revision: 0,
      configured: false,
    },
  });
  for (status of [503, 0]) {
    store.refresh(["board_editor"]);
    await vi.advanceTimersByTimeAsync(100);
    expect(store.get("board_editor")).toBe(snapshot);
    expect(store.getErrors().board_editor).toBeTruthy();
  }
  status = 404;
  store.refresh(["board_editor"]);
  await vi.advanceTimersByTimeAsync(100);
  expect(store.get("board_editor")).toEqual({ id: "demo", board: null });
});

it("clears editor and listing parameters on account or permission changes", async () => {
  const store = setup();
  const requests: string[] = [];
  vi.stubGlobal("fetch", async (path: string) => {
    requests.push(path);
    return Response.json({
      id: "private",
      board_id: "private",
      incarnation: "a",
    });
  });
  store.setScope("admin", "first:devices.manage");
  store.setTopics(["listing"], "private");
  store.setFilters("listing", { view: "users", q: "private-filter", page: 1 });
  store.connect();
  await vi.advanceTimersByTimeAsync(10);
  expect(store.get("board_editor")?.id).toBe("private");
  const sameScope = store.mutationScope();
  requests.length = 0;
  store.setScope("admin", "first:devices.read");
  await vi.advanceTimersByTimeAsync(100);
  expect(requests.some((path) => path.includes("private"))).toBe(false);
  expect(store.get("board_editor")).toBeUndefined();
  expect(sameScope()).toBe(false);
  store.setScope("admin", "second:devices.manage");
  await vi.advanceTimersByTimeAsync(100);
  expect(requests.some((path) => path.includes("private"))).toBe(false);
});

it("drops an editor snapshot immediately when the server revokes access", async () => {
  const store = setup();
  let revoked = false;
  vi.stubGlobal("fetch", async (path: string) =>
    revoked && path.endsWith("/boards/demo")
      ? new Response(null, { status: 403 })
      : Response.json({ id: "demo", board_id: "demo", incarnation: "a" }),
  );
  store.setTopics([], "demo");
  store.connect();
  await vi.advanceTimersByTimeAsync(10);
  expect(store.get("board_editor")?.id).toBe("demo");
  revoked = true;
  store.refresh(["board_editor"]);
  await vi.advanceTimersByTimeAsync(100);
  expect(store.get("board_editor")).toBeUndefined();
  expect(store.getErrors().board_editor).toBeTruthy();
});

it("discards a mixed board and connection read and reloads both", async () => {
  const store = setup();
  let reads = 0;
  vi.stubGlobal("fetch", async (path: string) => {
    if (path.endsWith("/device-connection"))
      return Response.json({ board_id: "demo", incarnation: "B", revision: 0 });
    if (path.endsWith("/boards/demo"))
      return Response.json({
        id: "demo",
        incarnation: ++reads === 1 ? "A" : "B",
      });
    return Response.json({});
  });
  store.setTopics([], "demo");
  store.connect();
  await vi.advanceTimersByTimeAsync(5);
  expect(store.get("board_editor")?.board?.incarnation).toBe("B");
  expect(reads).toBe(2);
});
it("blocks an old editor if the pair changed and the second read fails", async () => {
  const store = setup();
  let reads = 0;
  vi.stubGlobal("fetch", async (path: string) => {
    if (path.endsWith("/device-connection"))
      return Response.json({
        board_id: "demo",
        incarnation: reads === 1 ? "A" : "B",
      });
    if (path.endsWith("/boards/demo"))
      return Response.json(
        { id: "demo", incarnation: "A" },
        { status: ++reads === 3 ? 503 : 200 },
      );
    return Response.json({});
  });
  store.setTopics([], "demo");
  store.connect();
  await vi.advanceTimersByTimeAsync(5);
  store.refresh(["board_editor"]);
  await vi.advanceTimersByTimeAsync(100);
  expect(reads).toBe(3);
  expect(store.get("board_editor")).toMatchObject({
    replaced: true,
    board: { incarnation: "A" },
  });
  expect(store.getErrors().board_editor).toBeTruthy();
});

it("retains the last document on a temporary failure and drops it on denial", async () => {
  const store = setup();
  let status = 200;
  vi.stubGlobal("fetch", async (path: string) =>
    path.endsWith("device-documents/demo")
      ? Response.json(
          {
            board_id: "demo",
            incarnation: "A",
            revision: 1,
            document: { title: "private" },
          },
          { status },
        )
      : Response.json({}),
  );
  store.setTopics(["device_documents"]);
  store.setDeviceDocument("demo");
  store.connect();
  await vi.advanceTimersByTimeAsync(5);
  const current = store.get("device_document");
  expect(current?.document?.title).toBe("private");
  for (status of [503, 200, 403]) {
    store.refresh(["device_document"]);
    await vi.advanceTimersByTimeAsync(100);
    expect(store.get("device_document")).toBe(
      status === 403 ? undefined : current,
    );
    expect(!!store.getErrors().device_document).toBe(status !== 200);
  }
});

it("supersedes reads started before DELETE and coalesces the editor refresh", async () => {
  const store = setup();
  let reads = 0,
    lists = 0,
    deletes = 0;
  let finish!: (response: Response) => void;
  let signal!: AbortSignal;
  const connection = (revision: number) =>
    Response.json({
      board_id: "demo",
      incarnation: "A",
      revision,
      configured: revision > 0,
    });
  vi.stubGlobal("fetch", async (path: string, init: RequestInit) => {
    if (init.method === "DELETE") {
      deletes++;
      return new Response(null, { status: 204 });
    }
    if (path.endsWith("/boards")) {
      lists++;
      return Response.json([]);
    }
    if (path.endsWith("/device-connection")) {
      switch (++reads) {
        case 1:
          return connection(10);
        case 2:
          signal = init.signal!;
          return new Promise<Response>((resolve) => {
            finish = resolve;
          });
        case 3:
          return new Response(null, { status: 503 });
        default:
          return connection(0);
      }
    }
    return Response.json({ id: "demo", incarnation: "A" });
  });
  store.setTopics(["boards"], "demo");
  store.connect();
  await vi.advanceTimersByTimeAsync(1);
  store.refresh(["board_editor"]);
  await vi.advanceTimersByTimeAsync(50);
  store.refresh(["board_editor"]);
  await api.removeDeviceConnection("demo", 10, "A");
  expect(signal.aborted).toBe(true);
  await vi.advanceTimersByTimeAsync(100);
  expect(reads).toBe(3);
  expect(store.getErrors().board_editor).toBeTruthy();
  expect(store.get("board_editor")?.confirmingDelete).toBe(true);
  store.refresh(["board_editor"]);
  await vi.advanceTimersByTimeAsync(100);
  expect(store.get("board_editor")?.confirmingDelete).toBeUndefined();
  finish(connection(10));
  await vi.advanceTimersByTimeAsync(100);
  expect(store.get("board_editor")?.device_connection?.revision).toBe(0);
  expect(reads).toBe(4);
  expect(deletes).toBe(1);
  expect(lists).toBe(2);
});

it.each([false, true])(
  "retains revision 11 when DELETE of 10 completes after a push, reread fails: %s",
  async (fails) => {
    const store = setup();
    let finish!: () => void;
    let reads = 0;
    const board = { id: "demo", incarnation: "A", revision: 1 };
    const connection = (revision: number) => ({
      board_id: "demo",
      incarnation: "A",
      endpoint: "http://host",
      ca_pem: null,
      configured: true,
      revision,
    });
    vi.stubGlobal("fetch", async (path: string, init: RequestInit) => {
      if (init.method === "DELETE")
        return new Promise<Response>((resolve) => {
          finish = () => resolve(new Response(null, { status: 204 }));
        });
      if (path.endsWith("/device-connection")) {
        reads++;
        if (fails && reads === 2) return new Response(null, { status: 503 });
        return Response.json(connection(reads === 1 ? 10 : 11));
      }
      return Response.json(board);
    });
    store.setTopics([], "demo");
    store.connect();
    await vi.advanceTimersByTimeAsync(1);
    const editor = store.get("board_editor")!;
    const pending = api.removeDeviceConnection("demo", 10, "A");
    await vi.advanceTimersByTimeAsync(1);
    store.apply({
      epoch: "e",
      revision: 1,
      kind: "snapshot",
      data: { board_editor: { ...editor, device_connection: connection(11) } },
    });
    finish();
    await pending;
    expect(store.get("board_editor")?.device_connection?.revision).toBe(11);
    await vi.advanceTimersByTimeAsync(100);
    expect(reads).toBe(2);
    expect(store.get("board_editor")?.device_connection?.revision).toBe(11);
    if (fails) {
      expect(store.get("board_editor")?.confirmingDelete).toBe(true);
      expect(store.getErrors().board_editor).toBeTruthy();
      store.refresh(["board_editor"]);
      await vi.advanceTimersByTimeAsync(1);
    }
    expect(store.get("board_editor")?.confirmingDelete).toBeUndefined();
    store.apply({
      epoch: "e",
      revision: 2,
      kind: "update",
      data: { board_editor: { ...editor, device_connection: connection(10) } },
    });
    expect(store.get("board_editor")?.device_connection?.revision).toBe(11);
  },
);

it("waits for a partial first frame then requests only missing live topics", async () => {
  const store = setup();
  vi.stubGlobal("EventSource", TestStream);
  const paths: string[] = [];
  vi.stubGlobal("fetch", async (path: string) => {
    paths.push(path);
    return Response.json({ sessions: [] });
  });
  store.setTopics(["sessions", "runtimes"]);
  store.connect();
  store.apply({
    kind: "snapshot",
    epoch: "e",
    revision: 1,
    data: { runtimes: {} },
  });
  await vi.advanceTimersByTimeAsync(251);
  expect(paths).toEqual(["/api/v1/site", "/api/v1/admin/live?topics=sessions"]);
  expect(store.get("sessions")).toEqual([]);
  expect(store.get("runtimes")).toEqual({});
});

it("deduplicates consumers and discards a write after logout and login as the same user", async () => {
  const store = setup();
  const paths: string[] = [];
  let finish!: () => void;
  vi.stubGlobal("fetch", async (path: string, init: RequestInit) => {
    paths.push(path);
    if (init.method === "DELETE")
      return new Promise<Response>((resolve) => {
        finish = () => resolve(new Response(null, { status: 204 }));
      });
    return Response.json([]);
  });
  store.setScope("admin", "same");
  const first = store.watchPublic("device_documents");
  const second = store.watchPublic("device_documents");
  store.connect();
  await vi.advanceTimersByTimeAsync(1);
  expect(
    paths.filter((path) => path.endsWith("device-documents")),
  ).toHaveLength(1);
  const pending = api.deleteBoard("demo", false, 10, "A");
  await vi.advanceTimersByTimeAsync(1);
  store.setScope("site");
  store.setScope("admin", "same");
  await vi.advanceTimersByTimeAsync(1);
  paths.length = 0;
  finish();
  await pending;
  await vi.advanceTimersByTimeAsync(100);
  expect(paths).toEqual([]);
  first();
  second();
});

it("keeps the rental form mounted across pending and failed filter changes, but drops denied data", async () => {
  const store = setup();
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const root = createRoot(document.createElement("div"));
  let release!: (result: Response) => void;
  const requests: string[] = [];
  vi.stubGlobal("fetch", async (path: string) => {
    if (!path.includes("/rentals/editor")) return Response.json({});
    requests.push(path);
    if (path.includes("q="))
      return new Promise<Response>((resolve) => {
        release = resolve;
      });
    return Response.json({ users: [], query: { id: "one" } });
  });
  let visible: string | undefined;
  function Rental() {
    visible =
      events.useFilteredResource(store, "rental_editor")?.query.id ?? undefined;
    return null;
  }
  store.setTopics(["rental_editor"]);
  store.setFilters("editor", { id: "one" });
  store.connect();
  await act(async () => {
    root.render(createElement(Rental));
    await vi.advanceTimersByTimeAsync(5);
  });
  expect(visible).toBe("one");
  for (const status of [503, 403]) {
    await act(async () => {
      store.setFilters("editor", { id: "one", q: String(status) });
      await vi.advanceTimersByTimeAsync(5);
    });
    expect(visible).toBe("one");
    await act(async () => {
      release(new Response(null, { status }));
      await vi.advanceTimersByTimeAsync(5);
    });
    expect(visible).toBe(status === 503 ? "one" : undefined);
  }
  expect(requests).toHaveLength(3);
  act(() => root.unmount());
});

it("does not lose an invalidated live field when a second field changes mid-read", async () => {
  const store = setup();
  const paths: string[] = [];
  vi.stubGlobal("fetch", async (path: string, init: RequestInit) => {
    if (!path.includes("/live?")) return Response.json({});
    paths.push(path);
    if (paths.length === 2) return pendingRead(init.signal!).response;
    return Response.json({ sessions: [], runtimes: {} });
  });
  store.setTopics(["sessions", "runtimes"]);
  store.connect();
  await vi.advanceTimersByTimeAsync(1);
  store.refresh(["sessions"]);
  await vi.advanceTimersByTimeAsync(1);
  store.refresh(["runtimes"]);
  await vi.advanceTimersByTimeAsync(1);
  expect(paths.slice(1)).toEqual([
    "/api/v1/admin/live?topics=sessions",
    "/api/v1/admin/live?topics=runtimes%2Csessions",
  ]);
});

it("retries a failed query only once on a reconnect snapshot invalidating the same resource", async () => {
  const store = setup();
  let reads = 0;
  vi.stubGlobal("fetch", async (path: string) => {
    if (path.endsWith("/dtbs") && ++reads === 1)
      return new Response(null, { status: 503 });
    return Response.json([]);
  });
  store.setTopics(["dtbs"]);
  store.connect();
  await vi.advanceTimersByTimeAsync(1);
  store.apply({
    kind: "snapshot",
    epoch: "e",
    revision: 1,
    data: {},
    invalidated: ["dtbs"],
  });
  await vi.advanceTimersByTimeAsync(1);
  expect(store.get("dtbs")).toEqual([]);
  expect(reads).toBe(2);
});

it.each([true, false])(
  "confirms a DTB patch once with a concurrent read: %s",
  async (concurrentRead) => {
    const store = setup();
    const reads: ReturnType<typeof pendingRead>[] = [];
    const first = { name: "a.dtb", disabled: false };
    const other = { name: "b.dtb", disabled: false };
    const updated = { ...first, disabled: true };
    const patch = pendingRead();
    vi.stubGlobal("fetch", async (path: string, init: RequestInit) => {
      if (init.method === "PATCH") return patch.response;
      if (!path.endsWith("/dtbs")) return Response.json({});
      const read = pendingRead(init.signal!);
      reads.push(read);
      if (reads.length === 1) read.finish([first, other]);
      return read.response;
    });
    store.setTopics(["dtbs"]);
    store.connect();
    store.apply({ kind: "snapshot", epoch: "e", revision: 1, data: {} });
    await vi.advanceTimersByTimeAsync(1);
    const write = mutateDtb(store, first.name, () =>
      api.setDtbDisabled(first.name, true),
    );
    if (concurrentRead)
      store.apply({
        kind: "update",
        epoch: "e",
        revision: 2,
        invalidated: ["dtbs"],
        data: {},
      });
    await vi.advanceTimersByTimeAsync(1);
    const count = concurrentRead ? 2 : 1;
    expect(reads).toHaveLength(count);
    patch.finish(updated);
    await write;
    await vi.advanceTimersByTimeAsync(1);
    expect(store.get("dtbs")).toEqual([updated, other]);
    expect(reads).toHaveLength(count + 1);
    expect(reads[count].signal.aborted).toBe(false);
    const concurrent = { ...other, disabled: true };
    reads[count].finish([updated, concurrent]);
    if (concurrentRead) reads[1].finish([first, other]);
    await vi.advanceTimersByTimeAsync(1);
    expect(store.get("dtbs")).toEqual([updated, concurrent]);
  },
);
