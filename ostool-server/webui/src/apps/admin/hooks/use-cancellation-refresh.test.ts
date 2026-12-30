import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { admin, type Resources } from "@/api/events";
import { useCancellationRefresh } from "./use-cancellation-refresh";

const status = vi.hoisted(() => ({ connection: "reconnecting" }));
vi.mock("@/api/events", () => ({
  useConnection: () => status.connection,
  admin: { refresh: vi.fn() },
}));

it("shares bounded cancellation retries and stops them on hide, reconnect, completion or unmount", () => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  vi.useFakeTimers();
  const visibility = vi
    .spyOn(document, "visibilityState", "get")
    .mockReturnValue("visible");
  const root = createRoot(document.createElement("div"));
  function Harness({ phase }: { phase: string }) {
    useCancellationRefresh(
      ["a", "b"].map((id) => ({ id, phase })) as Resources["jobs"],
    );
    return null;
  }
  const render = (phase = "canceling") =>
    act(() => root.render(createElement(Harness, { phase })));
  try {
    render();
    vi.advanceTimersByTime(250);
    expect(admin.refresh).toHaveBeenCalledOnce();
    expect(admin.refresh).toHaveBeenCalledWith(["live"]);
    visibility.mockReturnValue("hidden");
    document.dispatchEvent(new Event("visibilitychange"));
    vi.advanceTimersByTime(4000);
    expect(admin.refresh).toHaveBeenCalledTimes(1);
    visibility.mockReturnValue("visible");
    document.dispatchEvent(new Event("visibilitychange"));
    vi.advanceTimersByTime(4000);
    expect(admin.refresh).toHaveBeenCalledTimes(5);
    expect(vi.getTimerCount()).toBe(0);
    render("completed");
    render();
    status.connection = "connected";
    render();
    expect(vi.getTimerCount()).toBe(0);
    status.connection = "reconnecting";
    render();
    expect(vi.getTimerCount()).toBe(4);
    render("completed");
    expect(vi.getTimerCount()).toBe(0);
    render();
  } finally {
    act(() => root.unmount());
    visibility.mockRestore();
    vi.useRealTimers();
  }
});
