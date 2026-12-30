import { expect, it } from "vitest";
import type { Runtime } from "@/types/api.generated";
import { boardStatus, canDeleteBoard, getBoardActions } from "./board-status";

const board = { disabled: false, dtb_disabled: false };
const idle: Runtime = {
  lease_state: "idle",
  active_session_id: null,
  last_release_error: null,
  persistence_error: null,
  persistence_pending: false,
  shared_resource_busy: false,
  updated_at: "",
};

it("does not assume that boards arriving before the runtime snapshot are idle", () => {
  expect(boardStatus(board)).toBe("unknown");
  expect(canDeleteBoard(undefined, false)).toBe(false);
  expect(canDeleteBoard(undefined, true)).toBe(false);
  expect(boardStatus({ ...board, disabled: true })).toBe("disabled");
  expect(boardStatus(board, idle)).toBe("idle");
  expect(canDeleteBoard(idle, false)).toBe(true);
});

it("distinguishes shared resources, maintenance and lease cleanup", () => {
  const busy = { ...idle, lease_state: "using" as const };
  expect(boardStatus(board, busy)).toBe("using");
  expect(canDeleteBoard(busy, false)).toBe(false);
  expect(canDeleteBoard(busy, true)).toBe(false);
  expect(canDeleteBoard({ ...busy, active_session_id: "session" }, true)).toBe(
    true,
  );
  const failedWithSession = {
    ...busy,
    lease_state: "error" as const,
    active_session_id: "session",
  };
  expect(canDeleteBoard(failedWithSession, false)).toBe(false);
  expect(canDeleteBoard(failedWithSession, true)).toBe(false);
  expect(
    getBoardActions(board, {
      ...failedWithSession,
      active_session_id: null,
    }).forceDelete.allowed,
  ).toBe(false);
  expect(
    getBoardActions(board, {
      ...failedWithSession,
      active_session_id: null,
    }).delete.allowed,
  ).toBe(true);
  expect(boardStatus(board, { ...busy, shared_resource_busy: true })).toBe(
    "shared",
  );
  expect(
    boardStatus(board, {
      ...busy,
      lease_state: "error",
      persistence_pending: true,
    }),
  ).toBe("error");
  expect(boardStatus(board, { ...idle, persistence_pending: true })).toBe(
    "pending",
  );
  expect(boardStatus({ ...board, dtb_disabled: null }, idle)).toBe(
    "dtb_unknown",
  );
  expect(boardStatus({ ...board, dtb_disabled: true }, idle)).toBe(
    "dtb_disabled",
  );
});

it("blocks every destructive action while completion is pending", () => {
  const actions = getBoardActions(board, {
    ...idle,
    persistence_pending: true,
  });
  expect(Object.values(actions).every(({ allowed }) => !allowed)).toBe(true);
  expect(actions.edit.reason).toContain("同步");
});

it("intersects runtime actions with the current permission set", () => {
  const actions = getBoardActions(board, idle, {
    can: (permission) => permission === "devices.manage",
  });
  expect(actions.edit.allowed).toBe(true);
  expect(actions.allocate.allowed).toBe(false);
  expect(actions.allocate.reason).toContain("权限");
  expect(actions.power.allowed).toBe(false);
});
