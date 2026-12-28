import type * as Wire from "@/types/api.generated";
import { request } from "../transport/http";

export const settings = {
  legalVersion(kind: "terms" | "privacy", version: number) {
    return request<Wire.LegalDocument>(`/api/v1/site/legal/${kind}/${version}`);
  },
  updateAccountSettings(
    revision: number,
    settings: Wire.AccountSettings,
    secret_updates?: Wire.SecretUpdates,
  ) {
    return request<Wire.SavedAccountSettings>(
      "/api/v1/admin/account-settings",
      {
        method: "PUT",
        bodyJson: {
          revision,
          settings,
          secret_updates,
        } satisfies Wire.AccountSettingsInput,
        invalidates: [
          "account_settings",
          "site",
          "deployment",
          "mail_deliveries",
          "security",
        ],
      },
    );
  },
  updateSite(revision: number, settings: Wire.SiteSettings) {
    return request<Wire.SavedSite>("/api/v1/admin/site-settings", {
      method: "PUT",
      bodyJson: { revision, settings } satisfies Wire.SiteUpdate,
      invalidates: ["site", "legal_history", "deployment"],
    });
  },
  testMailConnection(
    revision: number,
    settings: Wire.AccountSettings,
    secret_updates: Wire.SecretUpdates,
  ) {
    return request<Wire.MailTestResult>(
      "/api/v1/admin/account-settings/mail/test",
      {
        method: "POST",
        bodyJson: {
          revision,
          settings,
          secret_updates,
        } satisfies Wire.AccountSettingsInput,
        invalidates: ["mail_deliveries"],
      },
    );
  },
  updateTftpConfig(payload: Wire.AdminTftpConfigUpdateRequest) {
    return request<Wire.AdminTftpConfigResponse>("/api/v1/admin/tftp", {
      method: "PUT",
      bodyJson: payload,
      invalidates: ["tftp", "server"],
    });
  },
  reconcileTftp() {
    return request<Wire.AdminTftpStatusResponse>(
      "/api/v1/admin/tftp/reconcile",
      {
        method: "POST",
        invalidates: ["tftp_status", "live"],
      },
    );
  },
  updateServerConfig(payload: Wire.UpdateServerConfigRequest) {
    return request<Wire.AdminServerConfigResponse>(
      "/api/v1/admin/server-config",
      {
        method: "PUT",
        bodyJson: payload,
        invalidates: ["server", "tftp", "network", "deployment", "live"],
      },
    );
  },
};
