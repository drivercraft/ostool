import type {
  AdminBoardUpsertRequest,
  BoardConfig,
  LoaderImage,
  LoaderUpdateJob,
  VirtualDeviceSummary,
} from "@/types/api";
import { request } from "../transport/http";
import type { AdminStore } from "../store";

export const boards = {
  saveDeviceDocument: (
    id: string,
    revision: number,
    incarnation: string,
    document: import("@/types/api").DeviceDocument,
  ) =>
    request<import("@/types/api").AdminDeviceDocumentView>(
      `/api/v1/admin/device-documents/${encodeURIComponent(id)}`,
      {
        method: "PUT",
        bodyJson: { expected_incarnation: incarnation, revision, document },
        invalidates: ["device_documents", "device_document"],
      },
    ),
  removeDeviceConnection(
    id: string,
    expectedRevision: number,
    incarnation: string,
  ) {
    return request<void>(
      `/api/v1/admin/boards/${encodeURIComponent(id)}/device-connection?expected_revision=${expectedRevision}&expected_incarnation=${encodeURIComponent(incarnation)}`,
      {
        method: "DELETE",
        invalidates: ["boards", "board_editor", "live"],
      },
    );
  },
  saveDeviceConnection(
    id: string,
    input: {
      expected_incarnation: string;
      endpoint: string;
      token?: string;
      ca_pem?: string | null;
      expected_revision?: number;
    },
  ) {
    return request<import("@/types/api").DeviceConnection>(
      `/api/v1/admin/boards/${encodeURIComponent(id)}/device-connection`,
      {
        method: "PUT",
        bodyJson: input,
        invalidates: ["boards", "board_editor", "live"],
      },
    );
  },
  uploadLoaderImage(
    file: File,
    version?: string,
    uploadProgress?: (loaded: number, total: number) => void,
  ) {
    return request<LoaderImage>("/api/v1/admin/loader-images", {
      method: "POST",
      headers: version ? { "X-Image-Version": version } : undefined,
      body: file,
      uploadProgress,
      invalidates: ["live"],
    });
  },
  deleteLoaderImage(imageSha256: string) {
    return request<void>(
      `/api/v1/admin/loader-images/${encodeURIComponent(imageSha256)}`,
      { method: "DELETE", invalidates: ["live"] },
    );
  },
  queueLoaderUpdate(boardId: string, imageSha256: string) {
    return request<LoaderUpdateJob>(
      `/api/v1/admin/boards/${encodeURIComponent(boardId)}/loader-updates`,
      {
        method: "POST",
        bodyJson: { image_sha256: imageSha256 },
        invalidates: ["ota", "live"],
      },
    );
  },
  cancelLoaderUpdate(boardId: string, updateId: string) {
    return request<LoaderUpdateJob>(
      `/api/v1/admin/boards/${encodeURIComponent(boardId)}/loader-updates/${encodeURIComponent(updateId)}`,
      { method: "DELETE", invalidates: ["ota", "live"] },
    );
  },
  powerAction(payload: {
    request_id: string;
    action: "on" | "off";
    power_management: import("@/types/api").PowerManagementConfig;
  }) {
    return request<import("../contracts").PowerResult>(
      "/api/v1/admin/power-actions",
      { method: "POST", bodyJson: payload, invalidates: ["live"] },
    );
  },
  getPowerAction(id: string) {
    return request<import("../contracts").PowerResult>(
      `/api/v1/admin/power-actions/${encodeURIComponent(id)}`,
    );
  },
  recoverPowerAction(id: string) {
    return request<import("../contracts").PowerResult>(
      `/api/v1/admin/power-actions/${encodeURIComponent(id)}/recover`,
      { method: "POST", invalidates: ["power_actions", "live"] },
    );
  },
  createVirtualDevice(macAddress?: string) {
    return request<VirtualDeviceSummary>("/api/v1/admin/virtual-devices", {
      method: "POST",
      bodyJson: { mac_address: macAddress || null },
      invalidates: ["virtual", "live"],
    });
  },
  deleteVirtualDevice(deviceId: string) {
    return request<void>(
      `/api/v1/admin/virtual-devices/${encodeURIComponent(deviceId)}`,
      {
        method: "DELETE",
        invalidates: ["virtual", "live"],
      },
    );
  },
  createBoard(payload: AdminBoardUpsertRequest) {
    return request<BoardConfig>("/api/v1/admin/boards", {
      method: "POST",
      bodyJson: payload,
      invalidates: ["boards", "board_editor", "device_documents", "live"],
    });
  },
  updateBoard(boardId: string, payload: AdminBoardUpsertRequest) {
    return request<BoardConfig>(
      `/api/v1/admin/boards/${encodeURIComponent(boardId)}`,
      {
        method: "PUT",
        bodyJson: payload,
        invalidates: ["boards", "board_editor", "device_documents", "live"],
      },
    );
  },
  setBoardDisabled(
    boardId: string,
    disabled: boolean,
    expectedRevision: number,
    expectedIncarnation: string,
  ) {
    return request<BoardConfig>(
      `/api/v1/admin/boards/${encodeURIComponent(boardId)}`,
      {
        method: "PATCH",
        bodyJson: {
          disabled,
          expected_revision: expectedRevision,
          expected_incarnation: expectedIncarnation,
        },
        invalidates: ["boards", "board_editor", "live"],
      },
    );
  },
  deleteBoard(
    boardId: string,
    force: boolean,
    expectedRevision: number,
    expectedIncarnation: string,
  ) {
    const query = new URLSearchParams({
      force: String(force),
      expected_revision: String(expectedRevision),
      expected_incarnation: expectedIncarnation,
    });
    return request<void>(
      `/api/v1/admin/boards/${encodeURIComponent(boardId)}?${query}`,
      {
        method: "DELETE",
        invalidates: ["boards", "board_editor", "device_documents", "live"],
      },
    );
  },
};

export function boardSaved(
  store: AdminStore,
  previous: BoardConfig,
  saved: BoardConfig,
) {
  if (saved.id !== previous.id) return;
  // Only replace the version we edited. A newer response may already have arrived.
  const editor = store.get("board_editor");
  if (editor?.board !== previous) return;
  store.publish("board_editor", { ...editor, board: saved });
}
