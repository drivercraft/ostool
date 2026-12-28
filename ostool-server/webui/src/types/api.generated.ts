// Generated from the Rust wire types by pnpm contracts:generate. Do not edit.

export type CaptchaProvider = "image" | "turnstile";
/**
 * Managed providers use the same encrypted SMTP credential storage as custom SMTP.
 */
export type MailProvider = "smtp" | "brevo" | "mailjet" | "ses";
export type SmtpTls = "starttls" | "tls" | "loopback_plaintext";
export type AdminPowerSummary =
  | {
      kind: "manual";
    }
  | {
      kind: "custom";
    }
  | {
      control: RelayControl;
      key: SerialPortKey;
      kind: "zhongsheng_relay";
      resolved_device_path: string | null;
    }
  | {
      kind: "qemu";
      virtual_device_id: string;
    };
/**
 * How the relay controls the board's power input.
 */
export type RelayControl =
  | {
      mode: "switch";
    }
  | {
      mode: "power_button";
      power_off_press_ms: number;
      power_on_press_ms: number;
    };
export type SerialPortKeyKind = "serial_number" | "usb_id" | "usb_path" | "qemu";
export type SerialFlowControl = "none" | "rts_cts";
export type SerialParity = "none" | "odd" | "even" | "mark" | "space";
export type SerialStopBits = "one" | "one_point_five" | "two";
export type SerialRuntimePhase =
  "waiting_device" | "verifying" | "discovering" | "bound" | "recovering" | "failed" | "closed";
export type SessionLifecycleState = "active" | "releasing";
export type TftpConfig =
  | (BuiltinTftpConfig & {
      provider: "builtin";
    })
  | (SystemTftpdHpaConfig & {
      provider: "system_tftpd_hpa";
    });
export type Deployment = "local" | "lab";
/**
 * Local deployments use anonymous HTTP; public deployments require authenticated HTTPS.
 */
export type Edition = "local" | "public";
export type AxloaderSerialFlowControl = "none" | "rts_cts";
export type AxloaderSerialParity = "none" | "odd" | "even" | "mark" | "space";
export type AxloaderSerialStopBits = "one" | "one_point_five" | "two";
export type BootConfig =
  | {
      board_ip: string | null;
      bootm_addr: string | null;
      dtb_name: string | null;
      fit_load_addr: string | null;
      gatewayip: string | null;
      kernel_load_addr: string | null;
      kind: "uboot";
      netmask: string | null;
      network_mode: UbootNetworkMode & string;
      server_ip: string | null;
      use_tftp: boolean;
    }
  | (PxeProfile & {
      kind: "pxe";
    })
  | {
      /**
       * Optional board-owned device tree sent before the kernel.
       */
      dtb_name?: string | null;
      kind: "httpboot";
      /**
       * Optional host-side UART settings for axloader serial discovery.
       *
       * When omitted, the server uses the parameters reported by axloader (or
       * its protocol fallback). This setting is intentionally separate from
       * [`BoardConfig::serial`], which is retained for U-Boot/PXE consoles.
       */
      serial_parameters?: AxloaderSerialParameters | null;
    };
export type UbootNetworkMode = "dhcp" | "static_ip";
export type PowerManagementConfig =
  | {
      kind: "manual";
    }
  | (CustomPowerManagement & {
      kind: "custom";
    })
  | {
      control: RelayControl;
      key: SerialPortKey;
      kind: "zhongsheng_relay";
    }
  | {
      kind: "qemu";
      virtual_device_id: string;
    };
export type BoardLeaseState = "idle" | "using" | "releasing" | "error";
export type LoaderUpdatePhase =
  "queued" | "downloading" | "staged" | "confirming" | "succeeded" | "rolled_back" | "failed" | "cancelled";
export type PowerAction = "on" | "off";
export type HumanAction =
  "login" | "admin_login" | "register" | "registration_email" | "password_reset" | "configuration_test";
export type JobPhase = "queued" | "running" | "canceling" | "succeeded" | "failed" | "canceled" | "timed_out";
export type ListItems = ManagedUser[] | Rental[] | RentalRequestRow[];
export type LoginResult =
  | {
      authenticated: boolean;
      enrollment_required: boolean;
    }
  | {
      challenge_id: string;
      expires_in: number;
      mfa_required: boolean;
    };
export type BootConfigForInput =
  | {
      board_ip?: string | null;
      bootm_addr?: string | null;
      dtb_name?: string | null;
      fit_load_addr?: string | null;
      gatewayip?: string | null;
      kernel_load_addr?: string | null;
      kind: "uboot";
      netmask?: string | null;
      network_mode?: UbootNetworkMode & string;
      server_ip?: string | null;
      use_tftp?: boolean;
    }
  | (PxeProfileForInput & {
      kind: "pxe";
    })
  | {
      /**
       * Optional board-owned device tree sent before the kernel.
       */
      dtb_name?: string | null;
      kind: "httpboot";
      /**
       * Optional host-side UART settings for axloader serial discovery.
       *
       * When omitted, the server uses the parameters reported by axloader (or
       * its protocol fallback). This setting is intentionally separate from
       * [`BoardConfig::serial`], which is retained for U-Boot/PXE consoles.
       */
      serial_parameters?: AxloaderSerialParameters | null;
    };
export type PowerManagementConfigForInput =
  | {
      kind: "manual";
    }
  | (CustomPowerManagement & {
      kind: "custom";
    })
  | {
      control?: RelayControlForInput;
      key: SerialPortKey;
      kind: "zhongsheng_relay";
    }
  | {
      kind: "qemu";
      virtual_device_id: string;
    };
/**
 * How the relay controls the board's power input.
 */
export type RelayControlForInput =
  | {
      mode: "switch";
    }
  | {
      mode: "power_button";
      power_off_press_ms?: number;
      power_on_press_ms?: number;
    };
export type TftpConfigForInput =
  | (BuiltinTftpConfig & {
      provider: "builtin";
    })
  | (SystemTftpdHpaConfigForInput & {
      provider: "system_tftpd_hpa";
    });
export type Purpose = "register" | "password_reset";

export interface Envelope {
  data: {
    [k: string]: unknown;
  };
  epoch: string;
  invalidated?: string[];
  kind: "snapshot" | "update";
  revision: number;
}
export interface AccountOverview {
  account_summary: AccountSummary;
  catalog: CatalogBoard[];
  personal_tokens: PersonalTokenSummary[];
  profile: AccountProfile;
}
export interface AccountSummary {
  active: number;
  pending: number;
  scheduled: number;
}
export interface CatalogBoard {
  auto_approval_available: boolean;
  board_type: string;
  id: string;
  tags: string[];
}
export interface PersonalTokenSummary {
  created_at: string;
  expires_at: string | null;
  id: string;
  name: string;
}
export interface AccountProfile {
  allocation_policy: AllocationPolicy;
  can_access_admin: boolean;
  display_name: string | null;
  email: string;
  id: string;
  is_admin: boolean;
  permissions: string[];
  username: string;
}
export interface AllocationPolicy {
  board_types: string[];
  max_concurrent_sessions: number;
  max_duration_minutes: number;
  min_available_minutes: number;
}
/**
 * 后台业务策略；连接与主加密密钥留在启动配置，业务凭据单独加密保存。
 */
export interface AccountSettings {
  access_token_ttl_secs: number;
  admin_allowed_networks: string[];
  allow_registration: boolean;
  captcha_provider: CaptchaProvider;
  dev_registration_codes: boolean;
  device_code_ttl_secs: number;
  email_policy: EmailPolicy;
  login_lock_secs: number;
  login_max_failures: number;
  mail_hourly_limit: number;
  mail_provider: MailProvider & string;
  max_active_sessions: number;
  name_policy: NamePolicy;
  password_reset_enabled: boolean;
  password_reset_ttl_secs: number;
  refresh_token_ttl_secs: number;
  registration_email_policy: EmailPolicy;
  registration_email_verification: boolean;
  require_admin_mfa: boolean;
  ses_region: string;
  smtp_enabled: boolean;
  smtp_from: string | null;
  smtp_host: string | null;
  smtp_port: number;
  smtp_tls: SmtpTls;
  turnstile_hostnames: string[];
  turnstile_site_key: string | null;
}
export interface EmailPolicy {
  email_limit: number;
  ip_limit: number;
  max_attempts: number;
  resend_secs: number;
  ttl_secs: number;
  window_secs: number;
}
export interface NamePolicy {
  display_name_keywords: string[];
  username_keywords: string[];
}
export interface AccountSettingsView {
  revision: number;
  secrets: SecretStatus;
  settings: AccountSettings;
}
export interface SecretStatus {
  mail_credentials: {
    brevo?: MailCredentialStatus;
    mailjet?: MailCredentialStatus;
    ses?: MailCredentialStatus;
    smtp?: MailCredentialStatus;
  };
  mfa_key: boolean;
  turnstile_secret: boolean;
}
export interface MailCredentialStatus {
  password: boolean;
  username: boolean;
}
/**
 * Inventory projection. Operational commands and boot-network configuration
 * belong only in the explicitly selected administrator editor.
 */
export interface AdminBoardSummary {
  allow_instant_use: boolean;
  board_type: string;
  boot: AdminBootSummary;
  created_at: string | null;
  disabled: boolean;
  dtb_disabled: boolean | null;
  id: string;
  incarnation: string;
  network_identity: BoardNetworkIdentity | null;
  power_management: AdminPowerSummary;
  revision: number;
  serial: SerialConfig | null;
  tags: string[];
  updated_at: string | null;
}
export interface AdminBootSummary {
  kind: string;
}
export interface BoardNetworkIdentity {
  mac_address: string;
}
export interface SerialPortKey {
  kind: SerialPortKeyKind;
  value: string;
}
export interface SerialConfig {
  baud_rate: number;
  key: SerialPortKey;
  resolved_device_path?: string | null;
  resolved_usb_path?: string | null;
}
export interface AdminDeviceDocumentView {
  board_id: string;
  document: DeviceDocument | null;
  incarnation: string;
  revision: number;
}
export interface DeviceDocument {
  description: string;
  highlights: string[];
  image_url: string;
  specifications: Specification[];
  summary: string;
  title: string;
}
export interface Specification {
  name: string;
  value: string;
}
export interface AdminServerConfigEditable {
  audit_retention_days?: number | null;
  network: TftpNetworkConfig;
  upload_limits: UploadLimitsConfig;
}
export interface TftpNetworkConfig {
  interface: string;
}
export interface UploadLimitsConfig {
  max_concurrent_uploads: number;
  session_file_max_mib: number;
  session_max_files: number;
  session_total_max_mib: number;
  storage_max_mib: number;
  upload_timeout_secs: number;
  user_max_concurrent_uploads: number;
  user_total_max_mib: number;
}
export interface AdminServerConfigReadonly {
  data_dir: string;
  dtb_upload_max_mib: number;
  http_boot_public_base_url: string | null;
  listen_addr: string;
}
export interface AdminServerConfigResponse {
  editable: AdminServerConfigEditable;
  readonly: AdminServerConfigReadonly;
  revision: number;
}
export interface AdminSession {
  board_id: string;
  client_name: string | null;
  created_at: string;
  expires_at: string;
  id: string;
  last_heartbeat_at: string;
  owner_user_id: string | null;
  owner_username: string | null;
  rental_ends_at: string | null;
  rental_id: string | null;
  rental_starts_at: string | null;
  serial_connected: boolean;
  serial_runtime: SerialRuntimeStatus;
  state: SessionLifecycleState & string;
}
export interface SerialRuntimeStatus {
  error: string | null;
  parameters: SerialParameters | null;
  phase: SerialRuntimePhase;
  port: string | null;
  warning: string | null;
}
export interface SerialParameters {
  baud_rate: number;
  data_bits: number;
  flow_control: SerialFlowControl;
  parity: SerialParity;
  stop_bits: SerialStopBits;
}
export interface AdminTftpConfigResponse {
  active_tftp: TftpConfig;
  restart_required: boolean;
  revision: number;
  tftp: TftpConfig;
}
export interface BuiltinTftpConfig {
  bind_addr: string;
  enabled: boolean;
  root_dir: string;
}
export interface SystemTftpdHpaConfig {
  address: string;
  config_path: string;
  enabled: boolean;
  manage_config: boolean;
  options: string;
  reconcile_on_start: boolean;
  root_dir: string;
  service_name: string;
  username: string | null;
}
export interface AdminTftpStatusResponse {
  status: TftpStatus;
}
export interface TftpStatus {
  bind_addr_or_address: string | null;
  enabled: boolean;
  healthy: boolean;
  last_error: string | null;
  provider: string;
  resolved_netmask: string | null;
  resolved_server_ip: string | null;
  root_dir: string;
  service_state: string | null;
  writable: boolean;
}
export interface AuditAction {
  label: string;
  value: string;
}
export interface AuditEvent {
  action: string;
  actor_id: string | null;
  actor_kind: string;
  actor_name: string;
  created_at: string;
  details: unknown;
  duration_ms: number | null;
  finished_at: string | null;
  id: string;
  ip: string | null;
  method: string | null;
  request_id: string;
  resource: string;
  result: string;
  route: string | null;
  source: string;
  status_code: number | null;
  summary: string;
  target_id: string | null;
  user_agent: string | null;
}
export interface AuditFilters {
  action: string | null;
  actor: string | null;
  from: string | null;
  ip: string | null;
  page: number | null;
  page_size: number | null;
  q: string | null;
  resource: string | null;
  result: string | null;
  source: string | null;
  to: string | null;
}
export interface AuditPage {
  actions: AuditAction[];
  active: boolean;
  items: AuditEvent[];
  page: number;
  page_size: number;
  query: AuditFilters;
  resources: string[];
  retention_days: number | null;
  total: number;
}
export interface AuditStatus {
  healthy: boolean;
  write_failures: number;
}
export interface AuthConfig {
  allow_registration: boolean;
  capabilities: Capabilities;
  captcha_required: boolean;
  database_available: boolean;
  edition: Edition;
  email_security_available: boolean;
  enabled: boolean;
  password_reset_available: boolean;
  registration_email_verification: boolean;
  site?: SiteView | null;
}
export interface Capabilities {
  board_recovery: boolean;
  device_connections: boolean;
  device_documents: boolean;
  force_delete: boolean;
  force_end: boolean;
  host_qemu: boolean;
  http_boot_requires_connection: boolean;
  jobs: boolean;
  mode: Deployment;
  power_off_on_release: boolean;
  rentals: boolean;
  runtime_settings: boolean;
  session_history: boolean;
  site: boolean;
  tftp_management: boolean;
  trusted_permissions: string[];
}
export interface SiteView {
  auth: SiteAuth;
  privacy_published_at: string;
  privacy_version: number;
  revision: number;
  settings: SiteSettings;
  terms_published_at: string;
  terms_version: number;
  updated_at: string;
}
export interface SiteAuth {
  allow_registration: boolean;
  email_security_available: boolean;
  password_reset_available: boolean;
  registration_email_verification: boolean;
}
export interface SiteSettings {
  address: string;
  copyright: string;
  description: string;
  favicon_url: string;
  github_url: string;
  icp_number: string;
  icp_url: string;
  logo_url: string;
  maintenance: boolean;
  maintenance_message: string;
  name: string;
  operator: string;
  police_number: string;
  police_url: string;
  privacy_body: string;
  privacy_contact_email: string;
  privacy_title: string;
  short_name: string;
  support_email: string;
  support_phone: string;
  support_url: string;
  support_work_hours: string;
  tagline: string;
  terms_body: string;
  terms_title: string;
}
export interface AuthUser {
  allocation_policy: AllocationPolicy;
  can_access_admin: boolean;
  display_name: string | null;
  email: string;
  id: string;
  is_admin: boolean;
  mfa_enrollment_required: boolean;
  permissions: string[];
  role_id: string;
  username: string;
}
export interface Availability {
  items: OccupiedInterval[];
  query: RentalEditorFilters;
}
export interface OccupiedInterval {
  board_id: string;
  ends_at: string;
  starts_at: string;
  status: string;
}
export interface RentalEditorFilters {
  board: string;
  from: string | null;
  id: string | null;
  q: string;
  to: string | null;
  user: string | null;
}
export interface AxloaderSerialParameters {
  baud_rate: number;
  data_bits: number;
  flow_control: AxloaderSerialFlowControl;
  parity: AxloaderSerialParity;
  stop_bits: AxloaderSerialStopBits;
}
export interface BoardConfigResponse {
  allow_instant_use: boolean;
  board_type: string;
  boot: BootConfig;
  disabled: boolean;
  id: string;
  incarnation: string;
  network_identity?: BoardNetworkIdentity | null;
  notes: string | null;
  power_management: PowerManagementConfig;
  reset_command?: string | null;
  revision: number;
  serial: SerialConfig | null;
  tags: string[];
}
export interface PxeProfile {
  notes: string | null;
}
export interface CustomPowerManagement {
  power_off_cmd: string;
  power_on_cmd: string;
  resource_id?: string | null;
}
export interface CleanupResult {
  deleted: number;
}
export interface DashboardInfo {
  audit: AuditStatus;
  audit_retention_days: number | null;
  operations: DashboardOperations;
  ota_jobs: LoaderUpdateJob[];
  power_actions: PowerResult[];
  runtime: DashboardRuntime;
}
export interface DashboardOperations {
  active_rentals?: number | null;
  board_count_available: number | null;
  board_states: {
    [k: string]: number;
  };
  boards: number;
  cancelled_rentals?: number | null;
  conflicting_devices: number;
  database_available: boolean;
  devices: number;
  dtbs: number | null;
  enabled_users?: number | null;
  online_devices: number;
  pending_requests?: number | null;
  public: boolean;
  recent_audits?: number | null;
  recent_failures?: number | null;
  scheduled_rentals?: number | null;
  sessions: number;
  users?: number | null;
}
export interface LoaderUpdateJob {
  board_id: string;
  created_at: string | null;
  delivery_attempts: number;
  error: string | null;
  image: LoaderImage;
  mac_address: string;
  next_delivery_at: string | null;
  phase: LoaderUpdatePhase;
  update_id: string;
  waiting_for_device_change: boolean;
}
export interface LoaderImage {
  sha256: string;
  size: number;
  version: string | null;
}
export interface PowerResult {
  action: PowerAction;
  created_at: string | null;
  id: string;
  message: string | null;
  recovery_required: boolean;
  relay_key: SerialPortKey | null;
  state: string;
}
export interface DashboardRuntime {
  arch: string;
  history: HistoryPoint[];
  http: HttpMetrics;
  logical_cpus: number | null;
  pid: number;
  platform: string;
  sample: DashboardSample;
  started_at: string;
  tasks: DashboardTask[];
  uptime_secs: number;
  version: string;
}
export interface HistoryPoint {
  at: string;
  cpu_percent: number | null;
  memory_percent: number | null;
  rx: number | null;
  tx: number | null;
}
export interface HttpMetrics {
  errors: number;
  inflight: number;
  mean_latency_ms: number;
  requests: number;
  sse_connections: number;
}
export interface DashboardSample {
  cpu_percent?: number | null;
  database_backend?: string;
  database_latency_ms?: number;
  database_ok?: boolean;
  disk_available?: number | null;
  disk_total?: number | null;
  hostname?: string | null;
  interface?: string;
  load_average?: number[] | null;
  memory_available?: number | null;
  memory_total?: number | null;
  pool_idle?: number;
  pool_size?: number;
  process_rss?: number | null;
  ready: boolean;
  rx_bytes?: number | null;
  rx_bytes_per_second?: number | null;
  sampled_at?: string;
  tx_bytes?: number | null;
  tx_bytes_per_second?: number | null;
}
export interface DashboardTask {
  id: string;
  interval_secs: number;
  last_duration_ms: number | null;
  last_ok: boolean | null;
  last_run: string | null;
  name: string;
  next_run: string | null;
  runs: number;
  state: string;
}
export interface DeploymentInfo {
  access_token_ttl_secs: number;
  allow_registration: boolean;
  auth_enabled: boolean;
  database_connected: boolean;
  edition: Edition;
  public_base_url: string | null;
  security: {
    [k: string]: unknown;
  };
  storage: {
    [k: string]: string;
  };
}
export interface DevelopmentCode {
  expires_at: string;
  value: string;
}
export interface DeviceConnection {
  board_id: string;
  ca_pem: string | null;
  configured: boolean;
  endpoint: string | null;
  incarnation: string;
  revision: number;
}
export interface DeviceDocumentSummary {
  image_url: string;
  revision: number;
  summary: string;
  title: string;
  updated_at: string;
}
export interface DeviceDocumentView {
  document: DeviceDocument;
  id: string;
  revision: number;
}
export interface DtbFileResponse {
  disabled: boolean;
  name: string;
  relative_tftp_path_template: string;
  size: number;
  updated_at: string;
}
export interface EmailChallenge {
  challenge_id: string;
  expires_in: number;
  message: string;
  resend_after: number;
}
export interface ErrorResponse {
  code: string;
  details: unknown;
  message: string;
}
export interface HumanChallenge {
  action: HumanAction;
  cdata?: string | null;
  expires_in: number;
  id: string;
  image_data_url?: string | null;
  provider: CaptchaProvider;
  site_key?: string | null;
}
export interface JobSnapshot {
  bytes: number;
  cleanup_error: string | null;
  created_at: string | null;
  error: string | null;
  exit_code: number | null;
  id: string;
  kind: string;
  log_truncated: boolean;
  phase: JobPhase;
  session_id: string;
}
export interface LeaseFilters {
  board: string | null;
  from: string | null;
  page: number | null;
  page_size: number | null;
  q: string | null;
  reason: string | null;
  state: string | null;
  to: string | null;
}
export interface LeasePage {
  active: boolean;
  items: LeaseRecord[];
  page: number;
  page_size: number;
  query: LeaseFilters;
  total: number;
}
export interface LeaseRecord {
  board_id: string;
  board_type: string;
  client_name: string | null;
  created_at: string;
  end_reason: string | null;
  ended_at: string | null;
  expires_at: string;
  last_heartbeat_at: string;
  last_release_error: string | null;
  release_failures: number;
  rental_id: string | null;
  session_id: string;
  stop_reason: string | null;
  stop_requested_at: string | null;
  user_id: string | null;
  username: string | null;
}
export interface LegalDocument {
  body: string;
  content_hash: string;
  kind: string;
  published_at: string;
  title: string;
  version: number;
}
export interface LegalVersion {
  content_hash: string;
  kind: string;
  published_at: string;
  title: string;
  version: number;
}
export interface ListFilters {
  board: string;
  page: number | null;
  page_size: number | null;
  q: string;
  role: string;
  status: string;
  user: string;
  view: "users" | "rentals" | "rental_requests";
}
export interface ManagedUser {
  created_at: string;
  disabled: boolean;
  display_name: string | null;
  email: string;
  email_verified_at: string | null;
  id: string;
  last_login_at: string | null;
  last_login_ip: string | null;
  mfa_enabled: boolean;
  password_changed_at: string;
  role_id: string;
  updated_at: string;
  username: string;
}
export interface Rental {
  board_id: string;
  cancelled_at: string | null;
  created_at: string;
  ends_at: string;
  id: string;
  notes: string;
  released_at: string | null;
  source: string;
  starts_at: string;
  status: string;
  user_display_name: string | null;
  user_email: string;
  user_id: string;
  user_username: string;
}
export interface RentalRequestRow {
  board_id: string;
  created_at: string;
  decision_note: string;
  ends_at: string;
  id: string;
  notes: string;
  rental_id: string | null;
  reviewed_at: string | null;
  reviewed_by: string | null;
  starts_at: string;
  status: string;
  user_email: string;
  user_id: string;
}
export interface ListPage {
  active: boolean;
  items: ListItems;
  page: number;
  page_size: number;
  query: ListFilters;
  total: number;
}
export interface LoaderDeviceSummary {
  arch: string;
  boot_epoch: string;
  bound_board_id: string | null;
  conflict: boolean;
  current_mac_address: string;
  hardware: LoaderHardwareInfo;
  ip_address: string;
  last_seen_at: string;
  loader_version: string;
  mac_address: string;
  online: boolean;
}
export interface LoaderHardwareInfo {
  manufacturer: string | null;
  product: string | null;
  serial: string | null;
  version: string | null;
}
export interface LoaderOtaResources {
  images: LoaderImage[];
  jobs: LoaderUpdateJob[];
}
export interface MailDelivery {
  completed_at: string | null;
  created_at: string;
  development_code?: DevelopmentCode | null;
  error_code: string | null;
  id: string;
  purpose: string;
  recipient_email: string;
  status: string;
  transport: string;
}
export interface MailTestResult {
  message: string;
}
export interface ManagerSnapshot {
  candidates: number;
  leased: number;
  pending: number;
}
export interface MfaEnrollment {
  challenge_id: string;
  expires_in: number;
  otpauth_uri: string;
  qr_image: string;
  secret: string;
}
export interface NetworkInterfaceSummary {
  ipv4_addresses: string[];
  label: string;
  loopback: boolean;
  name: string;
  netmask: string | null;
}
export interface PermissionCapability {
  code: string;
  description: string;
  group: string;
  name: string;
  requires: string[];
}
export interface PersonalAccessToken {
  expires_at: string | null;
  id: string;
  name: string;
  token: string;
}
/**
 * Anonymous device directory. Never serialize BoardConfig into this response.
 */
export interface PublicDevice {
  board_type: string;
  disabled: boolean;
  id: string;
  tags: string[];
}
export interface RecoveryCodes {
  reauthenticate?: boolean | null;
  recovery_codes: string[];
}
export interface RentalApplicationResult {
  decision_note: string;
  id: string;
  rental_id: string | null;
  status: string;
}
export interface RentalBooking {
  board_id: string;
  ends_at: string;
  id: string;
  label: string;
  starts_at: string;
  status: string;
}
export interface RentalDetail {
  board_id: string;
  cancelled_at: string | null;
  created_at: string;
  ends_at: string;
  id: string;
  notes: string;
  released_at: string | null;
  source: string;
  starts_at: string;
  status: string;
  user_id: string;
}
export interface RentalEditorData {
  bookings: RentalBooking[];
  more_users: boolean;
  query: RentalEditorFilters;
  rental: RentalDetail | null;
  users: RentalEditorUser[];
}
export interface RentalEditorUser {
  disabled: boolean;
  display_name: string | null;
  email: string;
  id: string;
  username: string;
}
export interface RentalRequest {
  board_id: string;
  created_at: string;
  decision_note: string;
  ends_at: string;
  id: string;
  notes: string;
  rental_id: string | null;
  reviewed_at: string | null;
  starts_at: string;
  status: string;
  user_email: string;
  user_id: string;
}
export interface RevokedSession {
  current: boolean;
  revoked: boolean;
}
export interface Runtime {
  active_session_id: string | null;
  last_release_error: string | null;
  lease_state: BoardLeaseState;
  persistence_error: string | null;
  persistence_pending: boolean;
  shared_resource_busy: boolean;
  updated_at: string;
}
export interface SavedAccountSettings {
  revision: number;
  saved: boolean;
  settings: AccountSettings;
}
export interface SavedSite {
  revision: number;
  saved: boolean;
}
export interface SecuritySession {
  client: string;
  created_at: string;
  current: boolean;
  expires_at: string;
  id: string;
  ip: string | null;
  last_seen_at: string;
  user_agent: string | null;
}
export interface SecuritySessions {
  sessions: SecuritySession[];
}
export interface SecurityStatus {
  available: boolean;
  email_verification_available: boolean;
  email_verified: boolean;
  enabled: boolean;
  recovery_codes_remaining: number;
  require_admin_mfa: boolean;
}
export interface SerialPortSummary {
  current_device_path: string;
  label: string;
  manufacturer: string | null;
  port_type: string;
  primary_key_kind: SerialPortKeyKind | null;
  primary_key_value: string | null;
  product: string | null;
  serial_number: string | null;
  stable_identity: boolean;
  usb_id: string | null;
  usb_path: string | null;
  usb_product_id: number | null;
  usb_vendor_id: number | null;
}
export interface Session {
  board_id: string;
  client_name: string | null;
  created_at: string;
  expires_at: string;
  id: string;
  last_heartbeat_at: string;
  serial_connected: boolean;
  serial_runtime: SerialRuntimeStatus;
  state: SessionLifecycleState & string;
}
export interface SessionDetailResponse {
  board: PublicDevice;
  files: SharedSessionFileResponse[];
  serial_available: boolean;
  serial_connected: boolean;
  session: Session;
}
export interface SharedSessionFileResponse {
  filename: string;
  http_url: string | null;
  relative_path: string;
  size: number;
  tftp_url: string | null;
  uploaded_at: string;
}
export interface UserRole {
  administrator: boolean;
  allocation_policy: AllocationPolicy;
  builtin: boolean;
  code: string;
  created_at: string;
  description: string;
  enabled: boolean;
  id: string;
  name: string;
  permissions: string[];
  revision: number;
  updated_at: string;
  user_count: number;
}
export interface VerificationResult {
  verified: boolean;
}
export interface VirtualDeviceSummary {
  created_at: string;
  generation: number;
  id: string;
  mac_address: string;
  powered: boolean;
  serial_connected: boolean;
  tap: string;
}
export interface VirtualDevicesResponse {
  devices: VirtualDeviceSummary[];
  enabled: boolean;
}
/**
 * 后台业务策略；连接与主加密密钥留在启动配置，业务凭据单独加密保存。
 */
export interface AccountSettingsForInput {
  access_token_ttl_secs: number;
  admin_allowed_networks?: string[];
  allow_registration: boolean;
  captcha_provider: CaptchaProvider;
  dev_registration_codes?: boolean;
  device_code_ttl_secs: number;
  email_policy: EmailPolicyForInput;
  login_lock_secs: number;
  login_max_failures: number;
  mail_hourly_limit?: number;
  mail_provider?: MailProvider & string;
  max_active_sessions: number;
  name_policy?: NamePolicyForInput;
  password_reset_enabled: boolean;
  password_reset_ttl_secs: number;
  refresh_token_ttl_secs: number;
  registration_email_policy: EmailPolicyForInput;
  registration_email_verification: boolean;
  require_admin_mfa: boolean;
  ses_region?: string;
  smtp_enabled: boolean;
  smtp_from?: string | null;
  smtp_host?: string | null;
  smtp_port: number;
  smtp_tls: SmtpTls;
  turnstile_hostnames: string[];
  turnstile_site_key?: string | null;
}
export interface EmailPolicyForInput {
  email_limit?: number;
  ip_limit?: number;
  max_attempts?: number;
  resend_secs?: number;
  ttl_secs?: number;
  window_secs?: number;
}
export interface NamePolicyForInput {
  display_name_keywords?: string[];
  username_keywords?: string[];
}
export interface AccountSettingsInput {
  revision: number;
  secret_updates?: SecretUpdates;
  settings: AccountSettingsForInput;
}
export interface SecretUpdates {
  clear_turnstile_secret?: boolean;
  mail_credentials?: {
    brevo?: MailCredentialUpdates;
    mailjet?: MailCredentialUpdates;
    ses?: MailCredentialUpdates;
    smtp?: MailCredentialUpdates;
  };
  turnstile_secret?: string | null;
}
export interface MailCredentialUpdates {
  clear_password?: boolean;
  clear_username?: boolean;
  password?: string | null;
  username?: string | null;
}
export interface AdminBoardUpsertRequest {
  allow_instant_use?: boolean;
  board_type: string;
  boot: BootConfigForInput;
  disabled?: boolean;
  expected_incarnation?: string | null;
  expected_revision?: number | null;
  id?: string | null;
  network_identity?: BoardNetworkIdentity | null;
  notes?: string | null;
  power_management: PowerManagementConfigForInput;
  reset_command?: string | null;
  serial?: SerialConfig | null;
  tags?: string[];
}
export interface PxeProfileForInput {
  notes?: string | null;
}
export interface AdminTftpConfigUpdateRequest {
  expected_revision: number;
  tftp: TftpConfigForInput;
}
export interface SystemTftpdHpaConfigForInput {
  address: string;
  config_path: string;
  enabled: boolean;
  manage_config: boolean;
  options: string;
  reconcile_on_start: boolean;
  root_dir: string;
  service_name: string;
  username?: string | null;
}
export interface AllocationPolicyForInput {
  board_types?: string[];
  max_concurrent_sessions?: number;
  max_duration_minutes?: number;
  min_available_minutes?: number;
}
export interface AuditCleanup {
  keep_days: number;
}
export interface AuditFiltersForInput {
  action?: string | null;
  actor?: string | null;
  from?: string | null;
  ip?: string | null;
  page?: number | null;
  page_size?: number | null;
  q?: string | null;
  resource?: string | null;
  result?: string | null;
  source?: string | null;
  to?: string | null;
}
export interface AuthorizeDeviceRequest {
  user_code: string;
}
export interface Confirmation {
  challenge_id: string;
  code: string;
}
export interface ConnectionInput {
  ca_pem?: string | null;
  endpoint: string;
  expected_incarnation?: string | null;
  expected_revision?: number | null;
  token?: string | null;
}
export interface CreatePersonalAccessTokenRequest {
  expires_in_days?: number | null;
  name: string;
}
export interface CreateVirtualDeviceRequest {
  mac_address?: string | null;
}
export interface DeviceDocumentForInput {
  description?: string;
  highlights?: string[];
  image_url?: string;
  specifications?: Specification[];
  summary?: string;
  title?: string;
}
export interface DeviceDocumentInput {
  document: DeviceDocumentForInput;
  expected_incarnation?: string | null;
  revision: number;
}
export interface EmailRequest {
  action: Purpose;
  email: string;
  verification: HumanProof;
}
export interface HumanProof {
  captcha_code?: string | null;
  captcha_id?: string | null;
}
export interface LeaseFiltersForInput {
  board?: string | null;
  from?: string | null;
  page?: number | null;
  page_size?: number | null;
  q?: string | null;
  reason?: string | null;
  state?: string | null;
  to?: string | null;
}
export interface LegalConsent {
  accepted: boolean;
  privacy_version: number;
  terms_version: number;
}
export interface ListFiltersForInput {
  board?: string;
  page?: number | null;
  page_size?: number | null;
  q?: string;
  role?: string;
  status?: string;
  user?: string;
  view?: "users" | "rentals" | "rental_requests";
}
export interface LoginRequest {
  email: string;
  password: string;
  verification?: HumanProof;
}
export interface MfaLogin {
  challenge_id: string;
  code: string;
}
export interface PasswordInput {
  current_password: string;
  new_password: string;
}
export interface PowerRequest {
  action: PowerAction;
  power_management: PowerManagementConfigForInput;
  request_id: string;
}
export interface ProfileInput {
  current_password?: string | null;
  display_name?: string | null;
  email: string;
}
export interface QueueLoaderRequest {
  image_sha256: string;
}
export interface RegisterRequest {
  display_name?: string | null;
  email: string;
  email_challenge_id?: string | null;
  email_code?: string | null;
  legal?: LegalConsent;
  password: string;
  username: string;
  verification?: HumanProof;
}
export interface RentalApplication {
  board_id: string;
  ends_at: string;
  notes?: string;
  starts_at: string;
}
export interface RentalEditorFiltersForInput {
  board?: string;
  from?: string | null;
  id?: string | null;
  q?: string;
  to?: string | null;
  user?: string | null;
}
export interface RentalInput {
  board_id: string;
  ends_at: string;
  notes?: string;
  starts_at: string;
  user_id: string;
}
export interface ResetRequest {
  challenge_id: string;
  code: string;
  new_password: string;
}
export interface ReviewInput {
  decision: string;
  note?: string;
}
export interface RoleInput {
  allocation_policy?: AllocationPolicyForInput;
  code: string;
  description: string;
  enabled: boolean;
  name: string;
  permissions: string[];
  revision?: number | null;
}
export interface SetDisabledRequest {
  disabled: boolean;
  expected_incarnation?: string | null;
  expected_revision?: number | null;
}
export interface SiteSettingsForInput {
  address: string;
  copyright: string;
  description: string;
  favicon_url: string;
  github_url: string;
  icp_number: string;
  icp_url: string;
  logo_url: string;
  maintenance: boolean;
  maintenance_message: string;
  name: string;
  operator: string;
  police_number: string;
  police_url: string;
  privacy_body: string;
  privacy_contact_email?: string;
  privacy_title: string;
  short_name: string;
  support_email: string;
  support_phone: string;
  support_url: string;
  support_work_hours?: string;
  tagline: string;
  terms_body: string;
  terms_title: string;
}
export interface SiteUpdate {
  revision: number;
  settings: SiteSettingsForInput;
}
export interface StepUp {
  code?: string;
  password: string;
}
export interface UpdateServerConfigRequest {
  audit_retention_days?: number | null;
  expected_revision: number;
  network: TftpNetworkConfig;
  upload_limits: UploadLimitsConfigForInput;
}
export interface UploadLimitsConfigForInput {
  max_concurrent_uploads?: number;
  session_file_max_mib?: number;
  session_max_files?: number;
  session_total_max_mib?: number;
  storage_max_mib?: number;
  upload_timeout_secs?: number;
  user_max_concurrent_uploads?: number;
  user_total_max_mib?: number;
}
export interface UserInput {
  disabled: boolean;
  display_name?: string | null;
  email: string;
  password?: string | null;
  role_id: string;
  username: string;
}
export interface VerifyEmail {
  challenge_id: string;
  code: string;
}
export interface VerifyRegistrationEmail {
  challenge_id: string;
  code: string;
  email: string;
}
