import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import { useAction } from "@/components/forms";
import {
  newPowerRequestId,
  readPowerActionId,
  savePowerActionId,
} from "./power-action";

(
  globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT?: boolean }
).IS_REACT_ACT_ENVIRONMENT = true;

function mountAction() {
  let current!: ReturnType<typeof useAction>;
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  function Harness() {
    current = useAction();
    return null;
  }
  act(() => {
    root.render(createElement(Harness));
  });
  return {
    get current() {
      return current;
    },
    unmount() {
      act(() => {
        root.unmount();
      });
      container.remove();
    },
  };
}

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

it("recovers after ID generation or power request failure", async () => {
  const hook = mountAction();
  const send = vi
    .fn<(id: string) => Promise<void>>()
    .mockRejectedValueOnce(new Error("power failed"))
    .mockResolvedValueOnce(undefined);

  try {
    vi.stubGlobal("crypto", {
      getRandomValues() {
        throw new Error("rng unavailable");
      },
    });
    let ok = true;
    await act(async () => {
      ok = await hook.current.run(async () => {
        await send(newPowerRequestId());
      }, false);
    });
    expect(ok).toBe(false);
    expect(hook.current.pending).toBe(false);
    expect(send).not.toHaveBeenCalled();

    let seed = 0;
    vi.stubGlobal("crypto", {
      getRandomValues: (bytes: Uint8Array) => bytes.fill(++seed),
    });
    await act(async () => {
      ok = await hook.current.run(async () => {
        await send(newPowerRequestId());
      }, false);
    });
    expect(ok).toBe(false);
    expect(hook.current.pending).toBe(false);

    await act(async () => {
      ok = await hook.current.run(async () => {
        await send(newPowerRequestId());
      }, false);
    });
    expect(ok).toBe(true);
    expect(hook.current.pending).toBe(false);
    expect(send).toHaveBeenCalledTimes(2);
    expect(send).toHaveBeenNthCalledWith(1, "01".repeat(16));
    expect(send).toHaveBeenNthCalledWith(2, "02".repeat(16));
  } finally {
    hook.unmount();
  }
});

it("deduplicates concurrent power triggers in the same tick", async () => {
  const hook = mountAction();
  let resolveRequest!: () => void;
  const send = vi.fn(
    () =>
      new Promise<void>((resolve) => {
        resolveRequest = resolve;
      }),
  );

  try {
    let first!: Promise<boolean>;
    let second!: Promise<boolean>;
    await act(async () => {
      first = hook.current.run(() => send(), false);
      second = hook.current.run(() => send(), false);
      expect(await second).toBe(false);
      resolveRequest();
      expect(await first).toBe(true);
    });
    expect(send).toHaveBeenCalledTimes(1);
    expect(hook.current.pending).toBe(false);
  } finally {
    hook.unmount();
  }
});
