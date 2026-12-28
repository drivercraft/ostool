import { mutate } from "../mutations";
import type * as Wire from "@/types/api.generated";
import { request, requestResponse } from "../transport/http";

export const audit = {
  auditDetail(id: string) {
    return request<Wire.AuditEvent>(
      `/api/v1/admin/audits/${encodeURIComponent(id)}`,
    );
  },
  async exportAudit(filters: Wire.AuditFiltersForInput) {
    const params = new URLSearchParams();
    for (const [key, value] of Object.entries(filters)) {
      if (value !== undefined && value !== "") params.set(key, String(value));
    }
    return (
      await requestResponse(`/api/v1/admin/audits/export?${params}`)
    ).blob();
  },
  cleanupAudit(keep_days: number) {
    return mutate<Wire.CleanupResult>("/api/v1/admin/audits/cleanup", {
      method: "POST",
      bodyJson: { keep_days } satisfies Wire.AuditCleanup,
      invalidates: ["audit"],
    });
  },
};
