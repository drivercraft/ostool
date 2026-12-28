import { request } from "../transport/http";

export const sessions = {
  deleteSessionHistory(sessionId: string) {
    return request<void>(
      `/api/v1/admin/session-history/${encodeURIComponent(sessionId)}`,
      { method: "DELETE", invalidates: ["session_history"] },
    );
  },
  deleteSession(sessionId: string, force = false) {
    return request<void>(
      `/api/v1/admin/sessions/${encodeURIComponent(sessionId)}${force ? "?force=true" : ""}`,
      {
        method: "DELETE",
        invalidates: ["sessions", "runtimes", "live", "session_history"],
      },
    );
  },
};
