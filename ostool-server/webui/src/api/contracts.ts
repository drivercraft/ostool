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
  device_document:
    | import("@/types/api").DeviceDocumentView
    | import("@/types/api").AdminDeviceDocumentView;
  device_catalog: import("@/types/api").PublicDevice[];
  site: import("@/types/api").SiteView;
  legal_history: import("@/types/api").LegalVersion[];
  mail_deliveries: import("@/types/api").MailDelivery[];
  security: SecurityStatus;
  security_sessions: { sessions: SecuritySession[] };
  audit: import("@/types/api").AuditPage;
  session_history: import("@/types/api").LeasePage;
  dashboard: import("@/types/api").DashboardInfo;
  profile: AuthUser;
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
    replaced?: boolean;
    device_connection?: import("@/types/api").DeviceConnection;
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
  tftp: import("@/types/api").AdminTftpConfigResponse;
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

export type Capabilities = {
  mode: "local" | "lab";
  jobs: boolean;
  session_history: boolean;
  runtime_settings: boolean;
  tftp_management: boolean;
  host_qemu: boolean;
  site: boolean;
  device_connections: boolean;
  device_documents: boolean;
  force_delete: boolean;
  force_end: boolean;
  board_recovery: boolean;
  rentals: boolean;
  http_boot_requires_connection: boolean;
  trusted_permissions: string[];
  power_off_on_release: boolean;
};
export type AuthConfig = {
  capabilities?: Capabilities;
  site?: import("@/types/api").SiteView;
  edition: "local" | "public";
  enabled: boolean;
  allow_registration: boolean;
  database_available: boolean;
  captcha_required: boolean;
  registration_email_verification: boolean;
  email_security_available: boolean;
  password_reset_available?: boolean;
};

export type HumanAction =
  | "login"
  | "admin_login"
  | "register"
  | "registration_email"
  | "password_reset"
  | "configuration_test";
export interface HumanProof {
  captcha_id?: string;
  captcha_code?: string;
}
export interface HumanChallenge {
  id: string;
  action: HumanAction;
  provider: "image" | "turnstile";
  image_data_url?: string;
  site_key?: string;
  cdata?: string;
  expires_in: number;
}
export type LoginResult =
  | { authenticated: true; enrollment_required?: boolean; mfa_required?: false }
  | { mfa_required: true; challenge_id: string; expires_in: number };
export interface SecurityStatus {
  enabled: boolean;
  available: boolean;
  recovery_codes_remaining: number;
  email_verified: boolean;
  email_verification_available: boolean;
  require_admin_mfa: boolean;
}
export interface MfaEnrollment {
  challenge_id: string;
  secret: string;
  otpauth_uri: string;
  qr_image: string;
  expires_in: number;
}
export interface SecuritySession {
  id: string;
  client: string;
  created_at: string;
  last_seen_at: string;
  expires_at: string;
  ip: string | null;
  user_agent: string | null;
  current: boolean;
}
export interface EmailChallenge {
  challenge_id: string;
  expires_in: number;
  resend_after: number;
  message: string;
}

export interface AuthUser {
  role_id?: string;
  permissions?: string[];
  can_access_admin?: boolean;
  allocation_policy?: import("@/types/api").AllocationPolicy;
  id: string;
  username: string;
  email: string;
  display_name: string | null;
  is_admin: boolean;
  mfa_enrollment_required?: boolean;
}

export interface PersonalAccessToken {
  id: string;
  token: string;
  name: string;
  expires_at: string | null;
}
