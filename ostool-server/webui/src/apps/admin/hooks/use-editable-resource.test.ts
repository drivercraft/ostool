import { act, createElement, useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, onTestFinished, vi } from "vitest";
import * as events from "@/api/events";
import { api } from "@/api/resources";
import type { DeviceConnection } from "@/types/api.generated";
import { ApiRequestError, classifyEditError } from "@/api/transport/http";
import { editsSinceSubmit, useEditableResource } from "./use-editable-resource";

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
const snapshot = (
  revision: number,
  name = "initial",
  note = "",
  incarnation?: string,
) => ({
  incarnation,
  revision,
  value: { name, note },
});
const deleted = { kind: "deleted" as const, value: { name: "", note: "" } };
type WriteResult = ReturnType<typeof snapshot> | typeof deleted;
function mount(allowRemoval = false) {
  const root = createRoot(document.createElement("div"));
  const saved = vi.fn(),
    refresh = vi.fn();
  let resolve!: (s: WriteResult) => void;
  let reject!: (error: Error) => void;
  const save = vi.fn(
    () =>
      new Promise<WriteResult>((ok, fail) => {
        resolve = ok;
        reject = fail;
      }),
  );
  let current!: ReturnType<
    typeof useEditableResource<ReturnType<typeof snapshot>["value"]>
  >;
  function Harness({
    source,
    id,
  }: {
    source: ReturnType<typeof snapshot>;
    id: string;
  }) {
    current = useEditableResource({
      source,
      resourceKey: id,
      allowRemoval,
      classifyError: classifyEditError,
      save,
      onSaved: saved,
      refresh,
    });
    return null;
  }
  function render(source: ReturnType<typeof snapshot>, id = "board") {
    act(() => root.render(createElement(Harness, { source, id })));
  }
  render(snapshot(1));
  return {
    get current() {
      return current;
    },
    render,
    save,
    saved,
    refresh,
    async start() {
      await act(async () => {
        void current.submit();
      });
    },
    change(name: string) {
      act(() => current.form.setValue("name", name, { shouldDirty: true }));
    },
    finish(s: WriteResult) {
      return act(async () => resolve(s));
    },
    fail(code: string, status = 409) {
      return act(async () => reject(new ApiRequestError("失败", code, status)));
    },
    close() {
      act(() => root.unmount());
    },
  };
}
it("saves the accepted version, replays only later edits and ignores stale source", async () => {
  const f = mount();
  f.render(snapshot(2, "remote"));
  expect(f.current.draft.name).toBe("remote");
  f.change("submitted");
  await f.start();
  await f.start();
  expect(f.save).toHaveBeenCalledTimes(1);
  expect(f.save).toHaveBeenCalledWith(
    { name: "submitted", note: "" },
    snapshot(2, "remote"),
  );
  f.change("later");
  await f.finish(snapshot(3, "submitted", "canonical"));
  expect(f.current.draft).toEqual({ name: "later", note: "canonical" });
  expect(f.current.dirty).toBe(true);
  f.render(snapshot(3, "submitted", "canonical"));
  f.render(snapshot(2));
  expect(f.current.revision).toBe(3);
  f.close();
});
it("retains dirty edits on push, explicitly reloads and never rolls back higher revisions", async () => {
  const f = mount();
  f.change("dirty");
  f.render(snapshot(2));
  expect(f.current.conflict).toBe(true);
  await f.start();
  expect(f.save).not.toHaveBeenCalled();
  act(() => f.current.reload());
  f.change("save");
  await f.start();
  f.render(snapshot(4, "newer"));
  await f.finish(snapshot(3, "saved"));
  expect(f.current.draft.name).toBe("newer");
  expect(f.current.revision).toBe(4);
  f.close();
});
it("accepts a newer push when edits during save were reverted", async () => {
  const f = mount();
  f.change("submitted");
  await f.start();
  f.change("temporary");
  f.change("submitted");
  f.render(snapshot(3, "newer"));
  await f.finish(snapshot(2, "saved"));
  expect(f.current.conflict).toBe(false);
  expect(f.current.draft.name).toBe("newer");
  expect(f.current.revision).toBe(3);
  f.close();
});
it("allows duplicate-ID corrections but rereads a version conflict", async () => {
  const f = mount();
  f.change("duplicate");
  await f.start();
  await f.fail("conflict");
  expect(f.current.conflict).toBe(false);
  f.change("other");
  await f.start();
  await f.fail("board_revision_conflict");
  expect(f.current.conflict).toBe(true);
  expect(f.refresh).toHaveBeenCalledOnce();
  f.render(snapshot(2));
  expect(f.current.draft.name).toBe("other");
  act(() => f.current.reload());
  expect(f.current.conflict).toBe(false);
  f.close();
});
it("ignores completions after key changes and unmount", async () => {
  const f = mount();
  await f.start();
  f.render(snapshot(1, "other"), "second");
  await f.finish(snapshot(2));
  expect(f.current.draft.name).toBe("other");
  await f.start();
  f.close();
  await f.finish(snapshot(2));
  expect(f.saved).not.toHaveBeenCalled();
});

it("keeps the submitted draft after a temporary failure and blocks writes on a missing resource", async () => {
  const f = mount();
  f.change("draft");
  await f.start();
  await f.fail("unavailable", 503);
  expect(f.current.draft.name).toBe("draft");
  expect(f.current.conflict).toBe(false);
  await f.start();
  await f.fail("not_found", 404);
  await f.start();
  expect(f.save).toHaveBeenCalledTimes(2);
  expect(f.refresh).toHaveBeenCalledOnce();
  f.close();
});

it("blocks an old draft after parent replacement until explicitly reopened", async () => {
  const f = mount();
  f.render(snapshot(2, "first", "", "A"));
  f.change("private");
  await f.start();
  expect(f.save).toHaveBeenCalledWith(
    { name: "private", note: "" },
    snapshot(2, "first", "", "A"),
  );
  await f.fail("board_incarnation_conflict");
  expect(f.current.conflict).toBe(true);
  expect(f.refresh).toHaveBeenCalledOnce();
  f.render(snapshot(1, "replacement", "", "B"));
  expect(f.current.draft.name).toBe("private");
  await f.start();
  expect(f.save).toHaveBeenCalledTimes(1);
  act(() => f.current.reload());
  expect(f.current.draft.name).toBe("replacement");
  f.close();
});

it("keeps a clean editor blocked on replacement and ignores a late save", async () => {
  const f = mount();
  f.render(snapshot(2, "first", "", "A"));
  await f.start();
  f.render(snapshot(1, "other", "", "B"));
  await f.finish(snapshot(3, "late", "", "A"));
  expect(f.current.replaced).toBe(true);
  expect(f.current.draft.name).toBe("first");
  expect(f.saved).not.toHaveBeenCalled();
  f.close();
});
it("rejects retries after permission loss and clears the block for a new identity", async () => {
  const f = mount();
  f.change("old private data");
  await f.start();
  await f.fail("forbidden", 403);
  expect(f.current.denied).toBe(true);
  await f.start();
  expect(f.save).toHaveBeenCalledTimes(1);
  f.render(snapshot(1, "other"), "other-user");
  expect(f.current.draft.name).toBe("other");
  expect(f.current.conflict).toBe(false);
  f.close();
});

it("keeps a recreated connection when DELETE completes after a newer push", async () => {
  const f = mount();
  const recreated = snapshot(11, "https://new.test", "", "A");
  f.render(snapshot(10, "https://old.test", "", "A"));
  await f.start();
  f.render(recreated);
  await f.finish(deleted);
  f.render(recreated);
  expect(f.current.draft).toEqual(recreated.value);
  expect(f.current.saved).toEqual(recreated.value);
  expect(f.current.revision).toBe(11);
  await f.start();
  expect(f.save).toHaveBeenLastCalledWith(recreated.value, recreated);
  f.close();
});

it.each([false, true])(
  "accepts DELETE with a prior missing snapshot: %s",
  async (pushed) => {
    const f = mount();
    const missing = snapshot(0, "", "", "A");
    f.render(snapshot(10, "old", "", "A"));
    await f.start();
    if (pushed) f.render(missing);
    await f.finish(deleted);
    expect(f.current.draft).toEqual(missing.value);
    expect(f.current.revision).toBe(0);
    f.change("next");
    await f.start();
    expect(f.save).toHaveBeenLastCalledWith(
      { name: "next", note: "" },
      missing,
    );
    await f.finish(snapshot(11, "next", "", "A"));
    expect(f.current.revision).toBe(11);
    f.close();
  },
);

it("accepts a remote deletion of an existing connection", () => {
  const f = mount(true);
  f.render(snapshot(11, "new", "", "A"));
  f.render(snapshot(0, "", "", "A"));
  expect(f.current.revision).toBe(0);
  expect(f.current.draft).toEqual(deleted.value);
  f.close();
});

it("replays later input on the surviving connection after DELETE", async () => {
  const f = mount();
  f.render(snapshot(10, "old", "old CA", "A"));
  await f.start();
  f.change("edited");
  f.render(snapshot(11, "new", "new CA", "A"));
  await f.finish(deleted);
  expect(f.current.draft).toEqual({ name: "edited", note: "new CA" });
  expect(f.current.revision).toBe(11);
  expect(f.current.dirty).toBe(true);
  f.close();
});

it.each(["board", "other"])(
  "ignores a late DELETE after changing identity to %s",
  async (key) => {
    const f = mount();
    f.render(snapshot(10, "old", "", "A"));
    await f.start();
    f.render(snapshot(1, "new", "", key === "board" ? "B" : "A"), key);
    await f.finish(deleted);
    expect(f.saved).not.toHaveBeenCalled();
    expect(f.current.replaced).toBe(key === "board");
    expect(f.current.saved.name).toBe("new");
    if (key === "board") {
      expect(f.current.draft.name).toBe("old");
      act(() => f.current.reload());
    }
    expect(f.current.draft.name).toBe("new");
    f.close();
  },
);

it("replays nested changes against normalized rows by ID and treats unkeyed arrays as fields", () => {
  const submitted = {
    rows: [
      { id: "a", value: " before " },
      { id: "b", value: "old" },
    ],
    tags: ["submitted"],
  };
  const current = {
    rows: [submitted.rows[0], { id: "b", value: "editing" }],
    tags: ["late"],
  };
  const normalized = {
    rows: [
      { id: "b", value: "OLD" },
      { id: "a", value: "before" },
    ],
    tags: ["SUBMITTED"],
  };
  expect(editsSinceSubmit(submitted, current, normalized)).toEqual([
    ["rows.0.value", "editing"],
    ["tags", ["late"]],
  ]);
});

it("keeps edits made while saving on the saved baseline when a newer version arrives", async () => {
  const f = mount();
  f.render(snapshot(1, "first"));
  f.change("sent");
  await f.start();
  f.change("later");
  f.render(snapshot(3, "peer"));
  await f.finish(snapshot(2, "normalized", "canonical"));
  expect(f.current.revision).toBe(2);
  expect(f.current.draft).toEqual({ name: "later", note: "canonical" });
  expect(f.current.conflict).toBe(true);
  f.close();
});

function connection(revision: number, incarnation = "A"): DeviceConnection {
  return {
    board_id: "demo",
    incarnation,
    revision,
    configured: revision > 0,
    endpoint: revision ? "https://host-" + revision : null,
    ca_pem: null,
  };
}

async function connectionStore(initial = 0) {
  vi.useFakeTimers();
  vi.stubGlobal(
    "EventSource",
    class extends EventTarget {
      close() {}
    },
  );
  const store = new events.AdminStore("admin", { device_connections: true });
  vi.spyOn(events, "pageEvents").mockReturnValue(store);
  const reads: { signal: AbortSignal; finish: (rev: number) => void }[] = [];
  const writes: {
    method: string;
    body?: object;
    finish: (result?: DeviceConnection) => void;
    fail: () => void;
  }[] = [];
  let boardReads = 0;
  vi.stubGlobal("fetch", async (path: string, init: RequestInit) => {
    if (path.endsWith("/boards/demo")) {
      boardReads++;
      return Response.json({ id: "demo", incarnation: "A", revision: 8 });
    }
    if (init.method === "PUT" || init.method === "DELETE")
      return new Promise<Response>((resolve) => {
        writes.push({
          method: init.method!,
          body: init.body && JSON.parse(String(init.body)),
          finish: (result) =>
            resolve(
              result
                ? Response.json(result)
                : new Response(null, { status: 204 }),
            ),
          fail: () => resolve(new Response(null, { status: 503 })),
        });
      });
    return new Promise<Response>((resolve) => {
      reads.push({
        signal: init.signal!,
        finish: (rev) => resolve(Response.json(connection(rev))),
      });
    });
  });
  onTestFinished(() => {
    store.disconnect();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  });
  store.setTopics([], "demo");
  store.connect();
  store.apply({ kind: "snapshot", epoch: "e", revision: 1, data: {} });
  await vi.advanceTimersByTimeAsync(1);
  reads[0].finish(initial);
  await vi.advanceTimersByTimeAsync(1);
  return { store, reads, writes, boardReads: () => boardReads };
}

it.each([false, true])(
  "accepts confirmed absence after creating credentials, with later edits: %s",
  async (editing) => {
    const { store, reads, writes } = await connectionStore();
    const root = createRoot(document.createElement("div"));
    onTestFinished(() => act(() => root.unmount()));
    const snapshot = (source: DeviceConnection) => ({
      incarnation: source.incarnation,
      revision: source.revision,
      value: { endpoint: source.endpoint ?? "" },
    });
    let editor!: ReturnType<typeof useEditableResource<{ endpoint: string }>>;
    function Harness() {
      const source = useSyncExternalStore(
        store.subscribe,
        () => store.get("board_editor")!.device_connection!,
      );
      editor = useEditableResource({
        resourceKey: "demo",
        source: snapshot(source),
        allowRemoval: true,
        classifyError: classifyEditError,
        refresh: () => store.refresh(["board_editor"]),
        save: async ({ endpoint }, baseline) =>
          snapshot(
            await api.saveDeviceConnection("demo", {
              endpoint,
              expected_incarnation: baseline.incarnation,
              expected_revision: baseline.revision || undefined,
            }),
          ),
      });
      return null;
    }
    const change = (endpoint: string) =>
      act(() =>
        editor.form.setValue("endpoint", endpoint, { shouldDirty: true }),
      );
    async function tick(fn: () => void) {
      await act(async () => {
        fn();
        await vi.advanceTimersByTimeAsync(1);
      });
    }
    await tick(() => root.render(createElement(Harness)));
    change("https://host-11");
    await tick(() => void editor.submit());
    if (editing) change("https://later");
    await tick(() => writes[0].finish(connection(11)));
    expect(editor.revision).toBe(11);
    // The confirmation GET never sees 11. A second administrator has already
    // deleted it and the next authoritative snapshot is identical to the first.
    await tick(() =>
      store.apply({
        kind: "update",
        epoch: "e",
        revision: 2,
        data: {},
        invalidated: ["board_editor"],
      }),
    );
    await tick(() => reads[reads.length - 1].finish(0));
    if (editing) {
      expect(editor.draft.endpoint).toBe("https://later");
      expect(editor.conflict).toBe(true);
      expect(await editor.submit()).toBe(false);
      act(() => editor.reload());
    }
    expect(editor.revision).toBe(0);
    expect(editor.draft.endpoint).toBe("");
    expect(reads).toHaveLength(3);
    expect(reads[1].signal.aborted).toBe(true);
    change("https://new");
    await tick(() => void editor.submit());
    expect(writes[1].body).toEqual({
      endpoint: "https://new",
      expected_incarnation: "A",
    });
    await tick(() => writes[1].finish(connection(12)));
  },
);

it.each(["before", "after"])(
  "confirms the PUT once when the previous GET settles %s it",
  async (timing) => {
    const { store, reads, writes, boardReads } = await connectionStore();
    const parent = store.get("board_editor")!.board;
    store.refresh(["board_editor"]);
    await vi.advanceTimersByTimeAsync(1);
    const saved = api.saveDeviceConnection("demo", {
      endpoint: "https://host-11",
      expected_incarnation: "A",
    });
    await vi.advanceTimersByTimeAsync(1);
    if (timing === "before") {
      reads[1].finish(0);
      await vi.advanceTimersByTimeAsync(1);
    }
    writes[0].finish(connection(11));
    await saved;
    await vi.advanceTimersByTimeAsync(1);
    expect(store.get("board_editor")?.device_connection?.revision).toBe(11);
    expect(store.get("board_editor")?.board).toBe(parent);
    expect(reads[1].signal.aborted).toBe(true);
    expect(reads).toHaveLength(3);
    expect(boardReads()).toBe(3);
    if (timing === "after") reads[1].finish(0);
    await vi.advanceTimersByTimeAsync(1);
    expect(store.get("board_editor")?.device_connection?.revision).toBe(11);
    reads[2].finish(0);
    await vi.advanceTimersByTimeAsync(1);
    expect(store.get("board_editor")?.device_connection?.revision).toBe(0);
  },
);

it.each(["newer", "removed", "replaced", "absent", "logout"])(
  "ignores late credential PUT after %s",
  async (change) => {
    const { store, writes, reads } = await connectionStore();
    const saved = api.saveDeviceConnection("demo", {
      endpoint: "https://host-11",
      expected_incarnation: "A",
    });
    await vi.advanceTimersByTimeAsync(1);
    if (change === "removed") store.setTopics([]);
    else if (change === "logout") store.setScope("site");
    else {
      const old = store.get("board_editor")!;
      const incarnation = change === "replaced" ? "B" : "A";
      store.apply({
        kind: "update",
        epoch: "e",
        revision: 2,
        data: {
          board_editor: {
            ...old,
            board: { ...old.board!, incarnation },
            device_connection: connection(
              change === "absent" ? 0 : 12,
              incarnation,
            ),
          },
        },
      });
    }
    writes[0].finish(connection(11));
    await saved;
    await vi.advanceTimersByTimeAsync(1);
    const expected =
      change === "removed" || change === "logout"
        ? undefined
        : connection(
            change === "absent" ? 0 : 12,
            change === "replaced" ? "B" : "A",
          );
    expect(store.get("board_editor")?.device_connection).toEqual(expected);
    if (!expected || change === "replaced") expect(reads).toHaveLength(1);
  },
);

it("does not roll back a first publication while a non-removable resource still reads zero", async () => {
  const f = mount();
  f.render(snapshot(0, "empty", "", "A"));
  f.change("first");
  await f.start();
  await f.finish(snapshot(1, "published", "", "A"));
  f.render(snapshot(0, "empty", "", "A"));
  expect(f.current.revision).toBe(1);
  expect(f.current.draft.name).toBe("published");
  f.close();
});

it("keeps the PUT result while hidden and rechecks it once on return", async () => {
  const { store, writes, reads } = await connectionStore();
  const visibility = vi.spyOn(document, "visibilityState", "get");
  const saved = api.saveDeviceConnection("demo", {
    endpoint: "https://host-11",
    expected_incarnation: "A",
  });
  await vi.advanceTimersByTimeAsync(1);
  visibility.mockReturnValue("hidden");
  document.dispatchEvent(new Event("visibilitychange"));
  writes[0].finish(connection(11));
  await saved;
  expect(store.get("board_editor")?.device_connection?.revision).toBe(11);
  expect(reads).toHaveLength(1);
  visibility.mockReturnValue("visible");
  document.dispatchEvent(new Event("visibilitychange"));
  await vi.advanceTimersByTimeAsync(1);
  expect(reads).toHaveLength(2);
});

it("replaces an interrupted GET if the credential PUT fails without retrying the write", async () => {
  const { store, writes, reads } = await connectionStore();
  store.refresh(["board_editor"]);
  await vi.advanceTimersByTimeAsync(1);
  const saved = api.saveDeviceConnection("demo", {
    endpoint: "https://host-11",
    expected_incarnation: "A",
  });
  await vi.advanceTimersByTimeAsync(1);
  writes[0].fail();
  await expect(saved).rejects.toMatchObject({ status: 503 });
  await vi.advanceTimersByTimeAsync(1);
  expect(reads).toHaveLength(3);
  expect(writes).toHaveLength(1);
  reads[2].finish(12);
  await vi.advanceTimersByTimeAsync(1);
  expect(store.get("board_editor")?.device_connection?.revision).toBe(12);
});

it.each([
  "interrupted",
  "idle",
  "reading",
  "push",
  "logout",
  "reopened",
  "replaced",
])(
  "recovers a GET after DELETE fails only in the interrupted editor (%s)",
  async (scenario) => {
    const { store, reads, writes, boardReads } = await connectionStore(10);
    if (scenario !== "idle") {
      store.apply({
        kind: "update",
        epoch: "e",
        revision: 2,
        data: {},
        invalidated: ["board_editor"],
      });
      await vi.advanceTimersByTimeAsync(1);
    }
    const removal = api.removeDeviceConnection("demo", 10, "A");
    await vi.advanceTimersByTimeAsync(1);
    if (scenario !== "idle") expect(reads[1].signal.aborted).toBe(true);
    if (scenario === "logout") store.setScope("site");
    if (scenario === "reading") {
      store.refresh(["board_editor"]);
      await vi.advanceTimersByTimeAsync(1);
    }
    if (scenario === "reopened") {
      store.setTopics([]);
      store.setTopics([], "demo");
      await vi.advanceTimersByTimeAsync(1);
      reads[2].finish(12);
      await vi.advanceTimersByTimeAsync(1);
    }
    if (scenario === "push" || scenario === "replaced") {
      const editor = store.get("board_editor")!;
      const incarnation = scenario === "push" ? "A" : "B";
      store.apply({
        kind: "update",
        epoch: "e",
        revision: 3,
        data: {
          board_editor: {
            ...editor,
            board: { ...editor.board!, incarnation },
            device_connection: connection(12, incarnation),
          },
        },
      });
    }
    const before = reads.length;
    writes[0].fail();
    await expect(removal).rejects.toMatchObject({ status: 503 });
    await vi.advanceTimersByTimeAsync(1);
    expect(writes.map((w) => w.method)).toEqual(["DELETE"]);
    expect(reads).toHaveLength(before + Number(scenario === "interrupted"));
    expect(boardReads()).toBe(reads.length);
    if (scenario === "interrupted" || scenario === "reading")
      reads[2].finish(12);
    if (scenario !== "idle") reads[1].finish(10);
    await vi.advanceTimersByTimeAsync(1);
    expect(store.get("board_editor")?.device_connection?.revision).toBe(
      scenario === "logout" ? undefined : scenario === "idle" ? 10 : 12,
    );
  },
);

it("does not mark a reopened editor as pending when an old DELETE succeeds", async () => {
  const { store, reads, writes } = await connectionStore(10);
  const removal = api.removeDeviceConnection("demo", 10, "A");
  await vi.advanceTimersByTimeAsync(1);
  store.setTopics([]);
  store.setTopics([], "demo");
  await vi.advanceTimersByTimeAsync(1);
  reads[1].finish(12);
  await vi.advanceTimersByTimeAsync(1);
  writes[0].finish();
  await removal;
  await vi.advanceTimersByTimeAsync(1);
  expect(store.get("board_editor")?.confirmingDelete).toBeUndefined();
  expect(store.get("board_editor")?.device_connection).toEqual(connection(12));
  expect(reads).toHaveLength(2);
});

it("abandons a DELETE when the editor changes while awaiting cancellation", async () => {
  const { store, writes } = await connectionStore(10);
  store.refresh(["board_editor"]);
  await vi.advanceTimersByTimeAsync(1);
  let release!: () => void;
  const gate = new Promise<void>((resolve) => {
    release = resolve;
  });
  const cancel = store.client.cancelQueries.bind(store.client);
  vi.spyOn(store.client, "cancelQueries").mockImplementationOnce(
    async (...args) => {
      await cancel(...args);
      await gate;
    },
  );
  const removal = api.removeDeviceConnection("demo", 10, "A");
  await vi.advanceTimersByTimeAsync(1);
  expect(writes).toHaveLength(0);
  const result = removal.catch((error: unknown) => error);
  store.setTopics([]);
  release();
  await vi.advanceTimersByTimeAsync(1);
  expect(writes).toHaveLength(0);
  expect(await result).toMatchObject({ name: "AbortError" });
});
