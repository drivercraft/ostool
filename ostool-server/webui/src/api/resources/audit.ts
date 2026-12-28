import { request, requestResponse } from "../transport/http";

export const audit = {
  auditDetail(id: string) {
    return request<import("@/types/api").AuditEvent>(
      `/api/v1/admin/audits/${encodeURIComponent(id)}`,
    );
  },
  async exportAudit(filters: import("@/types/api").AuditFilters) {
    const params = new URLSearchParams();
    for (const [key, value] of Object.entries(filters)) {
      if (value !== undefined && value !== "") params.set(key, String(value));
    }
    return (
      await requestResponse(`/api/v1/admin/audits/export?${params}`)
    ).blob();
  },
  cleanupAudit(keep_days: number) {
    return request<{ deleted: number }>("/api/v1/admin/audits/cleanup", {
      method: "POST",
      bodyJson: { keep_days },
      invalidates: ["audit"],
    });
  },
};
