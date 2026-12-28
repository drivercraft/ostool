import type * as Wire from "@/types/api.generated";

export interface Resources {
  jobs: Wire.JobSnapshot[];
  listing: Wire.ListPage;
  rental_editor: Wire.RentalEditorData;
  device_documents: Record<string, Wire.DeviceDocumentSummary>;
  device_document:
    | { id: string; revision: 0; document: null }
    | Wire.DeviceDocumentView
    | Wire.AdminDeviceDocumentView;
  device_catalog: Wire.PublicDevice[];
  site: Wire.SiteView;
  legal_history: Wire.LegalVersion[];
  mail_deliveries: Wire.MailDelivery[];
  security: Wire.SecurityStatus;
  security_sessions: Wire.SecuritySessions;
  audit: Wire.AuditPage;
  session_history: Wire.LeasePage;
  dashboard: Wire.DashboardInfo;
  profile: Wire.AccountProfile;
  catalog: Wire.CatalogBoard[];
  availability_query: Wire.RentalEditorFilters;
  availability: Wire.Availability["items"];
  account_summary: Wire.AccountSummary;
  personal_tokens: Wire.PersonalTokenSummary[];
  roles: Wire.UserRole[];
  permissions: Wire.PermissionCapability[];
  deployment: Wire.DeploymentInfo;
  account_settings: Wire.AccountSettingsView;

  boards: Wire.AdminBoardSummary[];
  board_editor: {
    id: string;
    board: Wire.BoardConfigResponse | null;
    replaced?: boolean;
    confirmingDelete?: boolean;
    device_connection?: Wire.DeviceConnection;
  };
  sessions: Wire.AdminSession[];
  runtimes: Record<string, Wire.Runtime>;
  loaders: Wire.LoaderDeviceSummary[];
  ota: Wire.LoaderOtaResources;
  virtual: Wire.VirtualDevicesResponse;
  dtbs: Wire.DtbFileResponse[];
  serial: Wire.SerialPortSummary[];
  serial_manager: Wire.ManagerSnapshot;
  network: Wire.NetworkInterfaceSummary[];
  server: Wire.AdminServerConfigResponse;
  tftp: Wire.AdminTftpConfigResponse;
  tftp_status: Wire.TftpStatus;
  power_actions: Wire.PowerResult[];
}
export type Envelope = Omit<Wire.Envelope, "data"> & {
  data: Partial<Resources>;
};
export type Connection =
  "connecting" | "connected" | "reconnecting" | "expired";
