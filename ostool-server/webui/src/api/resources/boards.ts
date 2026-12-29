import { mutate } from "../mutations";
import type * as Wire from "@/types/api.generated";
import { revision } from "../transport/wire";
import { connectionSaved, type Snapshot } from "../queries";
import { ApiRequestError, classifyEditError, request } from "../transport/http";
import { pageEvents, type AdminStore } from "../events";

export const boards = {
  saveDeviceDocument: (
    id: string,
    revision: number,
    incarnation: string,
    document: Wire.DeviceDocument,
  ) =>
    mutate<Wire.AdminDeviceDocumentView>(
      `/api/v1/admin/device-documents/${encodeURIComponent(id)}`,
      {
        method: "PUT",
        bodyJson: {
          expected_incarnation: incarnation,
          revision,
          document,
        } satisfies Wire.DeviceDocumentInput,
        invalidates: ["device_documents"],
        fromEvents: true,
      },
    ),
  removeDeviceConnection(
    id: string,
    expectedRevision: number,
    incarnation: string,
  ) {
    const path = `/api/v1/admin/boards/${encodeURIComponent(id)}/device-connection?expected_revision=${revision(expectedRevision)}&expected_incarnation=${encodeURIComponent(incarnation)}`;
    return writeConnection(id, incarnation, expectedRevision, () =>
      mutate<void>(path, { method: "DELETE", invalidates: ["boards"] }),
    );
  },
  saveDeviceConnection(id: string, input: Wire.ConnectionInput) {
    return writeConnection(
      id,
      input.expected_incarnation,
      input.expected_revision ?? 0,
      () =>
        mutate<Wire.DeviceConnection>(
          `/api/v1/admin/boards/${encodeURIComponent(id)}/device-connection`,
          {
            method: "PUT",
            bodyJson: input,
            invalidates: ["boards", "live"],
            fromEvents: true,
          },
        ),
    );
  },
  uploadLoaderImage(
    file: File,
    version?: string,
    uploadProgress?: (loaded: number, total: number) => void,
  ) {
    return mutate<Wire.LoaderImage>("/api/v1/admin/loader-images", {
      method: "POST",
      headers: version ? { "X-Image-Version": version } : undefined,
      body: file,
      uploadProgress,
      invalidates: ["live"],
    });
  },
  deleteLoaderImage(imageSha256: string) {
    return mutate<void>(
      `/api/v1/admin/loader-images/${encodeURIComponent(imageSha256)}`,
      { method: "DELETE", invalidates: ["live"] },
    );
  },
  queueLoaderUpdate(boardId: string, imageSha256: string) {
    return mutate<Wire.LoaderUpdateJob>(
      `/api/v1/admin/boards/${encodeURIComponent(boardId)}/loader-updates`,
      {
        method: "POST",
        bodyJson: {
          image_sha256: imageSha256,
        } satisfies Wire.QueueLoaderRequest,
        invalidates: ["ota", "live"],
      },
    );
  },
  cancelLoaderUpdate(boardId: string, updateId: string) {
    return mutate<Wire.LoaderUpdateJob>(
      `/api/v1/admin/boards/${encodeURIComponent(boardId)}/loader-updates/${encodeURIComponent(updateId)}`,
      { method: "DELETE", invalidates: ["ota", "live"] },
    );
  },
  powerAction(payload: Wire.PowerRequest) {
    return mutate<Wire.PowerResult>("/api/v1/admin/power-actions", {
      method: "POST",
      bodyJson: payload,
      invalidates: ["live"],
    });
  },
  getPowerAction(id: string) {
    return request<Wire.PowerResult>(
      `/api/v1/admin/power-actions/${encodeURIComponent(id)}`,
    );
  },
  recoverPowerAction(id: string) {
    return mutate<Wire.PowerResult>(
      `/api/v1/admin/power-actions/${encodeURIComponent(id)}/recover`,
      { method: "POST", invalidates: ["power_actions", "live"] },
    );
  },
  createVirtualDevice(macAddress?: string) {
    return mutate<Wire.VirtualDeviceSummary>("/api/v1/admin/virtual-devices", {
      method: "POST",
      bodyJson: {
        mac_address: macAddress || null,
      } satisfies Wire.CreateVirtualDeviceRequest,
      invalidates: ["virtual", "live"],
    });
  },
  deleteVirtualDevice(deviceId: string) {
    return mutate<void>(
      `/api/v1/admin/virtual-devices/${encodeURIComponent(deviceId)}`,
      {
        method: "DELETE",
        invalidates: ["virtual", "live"],
      },
    );
  },
  createBoard(payload: Wire.AdminBoardUpsertRequest) {
    return mutate<Wire.BoardConfigResponse>("/api/v1/admin/boards", {
      method: "POST",
      bodyJson: payload,
      invalidates: ["boards", "board_editor", "device_documents", "live"],
      fromEvents: true,
    });
  },
  updateBoard(boardId: string, payload: Wire.AdminBoardUpsertRequest) {
    return mutate<Wire.BoardConfigResponse>(
      `/api/v1/admin/boards/${encodeURIComponent(boardId)}`,
      {
        method: "PUT",
        bodyJson: payload,
        // boardSaved owns the joint editor read even when SSE is connected.
        invalidates: ["boards", "device_documents", "live"],
        fromEvents: true,
      },
    );
  },
  setBoardDisabled(
    boardId: string,
    disabled: boolean,
    expectedRevision: number,
    expectedIncarnation: string,
  ) {
    return mutate<Wire.BoardConfigResponse>(
      `/api/v1/admin/boards/${encodeURIComponent(boardId)}`,
      {
        method: "PATCH",
        bodyJson: {
          disabled,
          expected_revision: expectedRevision,
          expected_incarnation: expectedIncarnation,
        } satisfies Wire.SetDisabledRequest,
        invalidates: ["boards", "board_editor", "live"],
        fromEvents: true,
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
      expected_revision: String(revision(expectedRevision)),
      expected_incarnation: expectedIncarnation,
    });
    return mutate<void>(
      `/api/v1/admin/boards/${encodeURIComponent(boardId)}?${query}`,
      {
        method: "DELETE",
        invalidates: ["boards", "board_editor", "device_documents", "live"],
        fromEvents: true,
      },
    );
  },
};

export function boardSaved(
  store: AdminStore,
  previous: Wire.BoardConfigResponse,
  saved: Wire.BoardConfigResponse,
) {
  if (saved.id !== previous.id) return;
  // Only replace the version we edited. A newer response may already have arrived.
  const editor = store.get("board_editor");
  if (editor?.board !== previous) return;
  store.publish("board_editor", { ...editor, board: saved });
  store.refresh(["board_editor"]);
}

// Only the original editor can confirm a write. Reopening the same board
// creates a different query even when the ID and incarnation are unchanged.
async function writeConnection<T extends Wire.DeviceConnection | void>(
  id: string,
  incarnation: string | null | undefined,
  revision: number,
  write: () => Promise<T>,
): Promise<T> {
  const store = pageEvents();
  const query = store.currentQuery("board_editor");
  const current = () => {
    const editor = store.get("board_editor");
    return (
      store.currentQuery("board_editor") === query &&
      !!incarnation &&
      editor?.id === id &&
      !editor.replaced &&
      editor.board?.incarnation === incarnation
    );
  };
  if (!query || !current()) return write();
  const interrupted = query.state.fetchStatus !== "idle";
  if (interrupted) {
    await store.cancel("board_editor");
    if (!current()) throw new DOMException("编辑器已变化", "AbortError");
  }
  const before = query.state.dataUpdateCount;
  let saved: T;
  try {
    saved = await write();
  } catch (error) {
    if (
      interrupted &&
      current() &&
      query.state.fetchStatus === "idle" &&
      query.state.dataUpdateCount === before &&
      classifyEditError(error) === "retry"
    )
      store.refresh(["board_editor"]);
    throw error;
  }
  if (!current()) return saved;
  if (saved && (saved.board_id !== id || saved.incarnation !== incarnation))
    throw new ApiRequestError(
      "原设备已被替换，请重新打开设备",
      "board_incarnation_conflict",
      409,
    );

  void store.cancel("board_editor");
  store.client.setQueryData<Snapshot>(query.queryKey, (snapshot) => {
    // A 204 only marks confirmation pending. Keep any concurrent recreation.
    if (saved === undefined) {
      const editor = snapshot?.board_editor;
      return (
        editor && {
          ...snapshot,
          board_editor: { ...editor, confirmingDelete: true },
        }
      );
    }
    // Even a structurally identical empty snapshot advances the update count.
    if (query.state.dataUpdateCount === before)
      return connectionSaved(snapshot, saved, revision);
  });
  store.refresh(["board_editor"]);
  return saved;
}
