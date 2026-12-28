import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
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
function mount() {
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
  const f = mount();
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
