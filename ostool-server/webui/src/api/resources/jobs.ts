import { mutate } from "../mutations";
import { requestResponse } from "../transport/http";

export const jobs = {
  cancelJob(id: string) {
    return mutate<void>("/api/v1/jobs/" + encodeURIComponent(id), {
      method: "DELETE",
      invalidates: ["live"],
    });
  },
  async jobLog(id: string, offset: number, signal: AbortSignal) {
    const response = await requestResponse(
      "/api/v1/jobs/" + encodeURIComponent(id) + "/log?offset=" + offset,
      { signal, cache: "no-store" },
    );
    const start = Number(response.headers.get("x-log-offset") ?? NaN);
    if (!Number.isSafeInteger(start) || start < 0)
      throw new Error("任务日志偏移量无效");
    return { start, bytes: new Uint8Array(await response.arrayBuffer()) };
  },
};
