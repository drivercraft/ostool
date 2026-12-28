import type {
  AdminServerConfigResponse,
  AdminTftpConfigResponse,
  AdminTftpConfigUpdateRequest,
  AdminTftpStatusResponse,
  UpdateServerConfigRequest,
} from "@/types/api";
import { request } from "../transport/http";

export const settings = {
  legalVersion(kind: "terms" | "privacy", version: number) {
    return request<import("@/types/api").LegalDocument>(
      `/api/v1/site/legal/${kind}/${version}`,
    );
  },
  updateAccountSettings(
    revision: number,
    settings: import("@/types/api").AccountSettings,
    secret_updates?: import("@/types/api").SecretUpdates,
  ) {
    return request<{
      revision: number;
      settings: import("@/types/api").AccountSettings;
    }>("/api/v1/admin/account-settings", {
      method: "PUT",
      bodyJson: { revision, settings, secret_updates },
      invalidates: [
        "account_settings",
        "site",
        "deployment",
        "mail_deliveries",
        "security",
      ],
    });
  },
  updateSite(revision: number, settings: import("@/types/api").SiteSettings) {
    return request<{ revision: number }>("/api/v1/admin/site-settings", {
      method: "PUT",
      bodyJson: { revision, settings },
      invalidates: ["site", "legal_history", "deployment"],
    });
  },
  testMailConnection(
    revision: number,
    settings: import("@/types/api").AccountSettings,
    secret_updates: import("@/types/api").SecretUpdates,
  ) {
    return request<{ message: string }>(
      "/api/v1/admin/account-settings/mail/test",
      {
        method: "POST",
        bodyJson: { revision, settings, secret_updates },
        invalidates: ["mail_deliveries"],
      },
    );
  },
  updateTftpConfig(payload: AdminTftpConfigUpdateRequest) {
    return request<AdminTftpConfigResponse>("/api/v1/admin/tftp", {
      method: "PUT",
      bodyJson: payload,
      invalidates: ["tftp", "server", "tftp_status", "live"],
    });
  },
  reconcileTftp() {
    return request<AdminTftpStatusResponse>("/api/v1/admin/tftp/reconcile", {
      method: "POST",
      invalidates: ["tftp_status", "live"],
    });
  },
  updateServerConfig(payload: UpdateServerConfigRequest) {
    return request<AdminServerConfigResponse>("/api/v1/admin/server-config", {
      method: "PUT",
      bodyJson: payload,
      invalidates: ["server", "tftp", "network", "deployment", "live"],
    });
  },
};
