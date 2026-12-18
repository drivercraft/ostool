import { afterEach, expect, it, vi } from "vitest";
import {
  newPowerRequestId,
  readPowerActionId,
  savePowerActionId,
} from "./power-action";

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

it("generates distinct power request IDs without randomUUID on HTTP", () => {
  let seed = 0;
  vi.stubGlobal("crypto", {
    getRandomValues: (bytes: Uint8Array) => bytes.fill(++seed),
  });
  expect(newPowerRequestId()).toBe("01".repeat(16));
  expect(newPowerRequestId()).toBe("02".repeat(16));
});

it("tracks a pending action across reloads until it completes", () => {
  const key = "ostool-power:board";
  const id = newPowerRequestId();
  savePowerActionId(key, id);
  expect(readPowerActionId(key)).toBe(id);
  savePowerActionId(key, null);
  expect(readPowerActionId(key)).toBe("");
});

it("tolerates unavailable storage when tracking power requests", () => {
  const blocked = () => {
    throw new DOMException("blocked", "SecurityError");
  };
  vi.spyOn(window, "sessionStorage", "get").mockImplementation(blocked);
  expect(readPowerActionId("board")).toBe("");
  savePowerActionId("board", "request");
  savePowerActionId("board", null);
});
