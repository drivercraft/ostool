import type {
  AdminServerConfigResponse,
  BoardConfig,
  AdminBoardSummary,
  AdminSession,
  LoaderDeviceSummary,
  LoaderOtaResources,
  VirtualDevicesResponse,
  DtbFileResponse,
  SerialPortSummary,
  NetworkInterfaceSummary,
  TftpConfig,
  TftpStatus,
} from "@/types/api";

export interface PowerResult {
  created_at: string | null;
  id: string;
  action: "on" | "off";
  state: "running" | "succeeded" | "failed" | "recovered";
  message: string | null;
  recovery_required: boolean;
  relay_key: import("@/types/api").SerialPortKey | null;
}
export interface Runtime {
  lease_state: "idle" | "using" | "releasing" | "error";
  active_session_id: string | null;
  last_release_error: string | null;
  shared_resource_busy?: boolean;
  persistence_pending?: boolean;
  persistence_error?: string | null;
}
export interface Resources {
  jobs: {
    created_at?: string | null;
    id: string;
    session_id: string;
    phase: string;
    kind: string;
    error: string | null;
    cleanup_error: string | null;
    bytes: number;
    log_truncated: boolean;
  }[];

  listing: import("@/types/api").ListPage<
    | import("@/types/api").ManagedUser
    | import("@/types/api").Rental
    | import("@/types/api").RentalRequest
  >;
  rental_editor: import("@/types/api").RentalEditorData;
  device_documents: Record<string, import("@/types/api").DeviceDocumentSummary>;
  device_document: import("@/types/api").DeviceDocumentView;
  device_catalog: import("@/types/api").PublicDevice[];
  site: import("@/types/api").SiteView;
  legal_history: import("@/types/api").LegalVersion[];
  mail_deliveries: import("@/types/api").MailDelivery[];
  security: import("./client").SecurityStatus;
  security_sessions: { sessions: import("./client").SecuritySession[] };
  audit: import("@/types/api").AuditPage;
  session_history: import("@/types/api").LeasePage;
  dashboard: import("@/types/api").DashboardInfo;
  profile: import("./client").AuthUser;
  catalog: import("@/types/api").CatalogBoard[];
  availability_query: import("@/types/api").RentalEditorFilters;
  availability: import("@/utils/rental-calendar").RentalWindow[];
  account_summary: { active: number; scheduled: number; pending: number };
  personal_tokens: import("@/types/api").PersonalTokenSummary[];
  roles: import("@/types/api").UserRole[];
  permissions: import("@/types/api").PermissionCapability[];
  deployment: import("@/types/api").DeploymentInfo;
  account_settings: import("@/types/api").AccountSettingsView;

  boards: AdminBoardSummary[];
  board_editor: {
    id: string;
    board: BoardConfig | null;
    device_connection?: import("@/types/api").DeviceConnection | null;
  };
  sessions: AdminSession[];
  runtimes: Record<string, Runtime>;
  loaders: LoaderDeviceSummary[];
  ota: LoaderOtaResources;
  virtual: VirtualDevicesResponse;
  dtbs: DtbFileResponse[];
  serial: SerialPortSummary[];
  serial_manager: { pending: number; candidates: number; leased: number };
  network: NetworkInterfaceSummary[];
  server: AdminServerConfigResponse;
  tftp: TftpConfig;
  tftp_status: TftpStatus;
  power_actions: PowerResult[];
}
export interface Envelope {
  epoch: string;
  revision: number;
  kind: "snapshot" | "update";
  data: Partial<Resources>;
  invalidated?: string[];
}
export type Connection =
  "connecting" | "connected" | "reconnecting" | "expired";
