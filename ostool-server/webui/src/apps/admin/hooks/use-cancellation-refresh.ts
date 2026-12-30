import { useEffect } from "react";
import { admin, useConnection, type Resources } from "@/api/events";

export function useCancellationRefresh(visible: Resources["jobs"]) {
  const connection = useConnection();
  const pending = visible
    .filter((job) => job.phase === "canceling")
    .map((job) => job.id)
    .sort()
    .join(",");
  useEffect(() => {
    if (!pending || connection !== "reconnecting") return;
    return watchCancellations(() => admin.refresh(["live"]));
  }, [connection, pending]);
}

// Share one bounded fallback across all visible rows.
function watchCancellations(refresh: () => void) {
  let timers: ReturnType<typeof setTimeout>[] = [];
  function stop() {
    timers.forEach(clearTimeout);
    timers = [];
  }
  function schedule() {
    stop();
    if (document.visibilityState === "visible")
      timers = [250, 750, 1500, 3000].map((delay) =>
        setTimeout(refresh, delay),
      );
  }
  schedule();
  document.addEventListener("visibilitychange", schedule);
  return () => {
    stop();
    document.removeEventListener("visibilitychange", schedule);
  };
}
