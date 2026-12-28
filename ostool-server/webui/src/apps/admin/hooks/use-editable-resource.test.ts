import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { ApiRequestError, classifyEditError } from "@/api/transport/http";
import { useEditableResource } from "./use-editable-resource";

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
function mount() {
  const root = createRoot(document.createElement("div"));
  const saved = vi.fn(),
    refresh = vi.fn();
  let resolve!: (s: ReturnType<typeof snapshot>) => void;
  let reject!: (error: Error) => void;
  const save = vi.fn(
    () =>
      new Promise<ReturnType<typeof snapshot>>((ok, fail) => {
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
    start() {
      act(() => {
        void current.submit();
      });
    },
    change(name: string) {
      act(() => current.update((old) => ({ ...old, name })));
    },
    finish(s: ReturnType<typeof snapshot>) {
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
  f.start();
  f.start();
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
  f.start();
  expect(f.save).not.toHaveBeenCalled();
  act(() => f.current.reload());
  f.change("save");
  f.start();
  f.render(snapshot(4, "newer"));
  await f.finish(snapshot(3, "saved"));
  expect(f.current.draft.name).toBe("newer");
  expect(f.current.revision).toBe(4);
  f.close();
});
it("accepts a newer push when edits during save were reverted", async () => {
  const f = mount();
  f.change("submitted");
  f.start();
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
  f.start();
  await f.fail("conflict");
  expect(f.current.conflict).toBe(false);
  f.change("other");
  f.start();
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
  f.start();
  f.render(snapshot(1, "other"), "second");
  await f.finish(snapshot(2));
  expect(f.current.draft.name).toBe("other");
  f.start();
  f.close();
  await f.finish(snapshot(2));
  expect(f.saved).not.toHaveBeenCalled();
});

it("keeps the submitted draft after a temporary failure and blocks writes on a missing resource", async () => {
  const f = mount();
  f.change("draft");
  f.start();
  await f.fail("unavailable", 503);
  expect(f.current.draft.name).toBe("draft");
  expect(f.current.conflict).toBe(false);
  f.start();
  await f.fail("not_found", 404);
  f.start();
  expect(f.save).toHaveBeenCalledTimes(2);
  expect(f.refresh).toHaveBeenCalledOnce();
  f.close();
});

it("blocks an old draft after parent replacement until explicitly reopened", async () => {
  const f = mount();
  f.render(snapshot(2, "first", "", "A"));
  f.change("private");
  f.start();
  expect(f.save).toHaveBeenCalledWith(
    { name: "private", note: "" },
    snapshot(2, "first", "", "A"),
  );
  await f.fail("board_incarnation_conflict");
  expect(f.current.conflict).toBe(true);
  expect(f.refresh).toHaveBeenCalledOnce();
  f.render(snapshot(1, "replacement", "", "B"));
  expect(f.current.draft.name).toBe("private");
  f.start();
  expect(f.save).toHaveBeenCalledTimes(1);
  act(() => f.current.reload());
  expect(f.current.draft.name).toBe("replacement");
  f.close();
});

it("keeps a clean editor blocked on replacement and ignores a late save", async () => {
  const f = mount();
  f.render(snapshot(2, "first", "", "A"));
  f.start();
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
  f.start();
  await f.fail("forbidden", 403);
  expect(f.current.denied).toBe(true);
  f.start();
  expect(f.save).toHaveBeenCalledTimes(1);
  f.render(snapshot(1, "other"), "other-user");
  expect(f.current.draft.name).toBe("other");
  expect(f.current.conflict).toBe(false);
  f.close();
});
