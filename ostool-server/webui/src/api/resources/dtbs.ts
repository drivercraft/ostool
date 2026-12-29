import { mutate, mutateDtbFile } from "../mutations";
import type * as Wire from "@/types/api.generated";
import { type RequestOptions } from "../transport/http";
import type { AdminStore } from "../store";

export type DtbUploadOptions = Pick<
  RequestOptions,
  "signal" | "uploadProgress"
>;

export const dtbs = {
  createDtb(dtbName: string, file: Blob, options?: DtbUploadOptions) {
    return mutateDtbFile("/api/v1/admin/dtbs", {
      ...options,
      method: "POST",
      invalidates: ["dtbs", "boards", "board_editor", "live"],
      headers: {
        "X-Dtb-Name": dtbName,
      },
      body: file,
    });
  },
  updateDtb(
    currentName: string,
    nextName?: string | null,
    file?: Blob | null,
    options?: DtbUploadOptions,
  ) {
    const headers = new Headers();
    if (nextName) {
      headers.set("X-Dtb-Name", nextName);
    }
    return mutateDtbFile(
      `/api/v1/admin/dtbs/${encodeURIComponent(currentName)}`,
      {
        ...options,
        method: "PUT",
        invalidates: ["dtbs", "boards", "board_editor", "live"],
        headers,
        body: file ?? undefined,
      },
    );
  },
  setDtbDisabled(name: string, disabled: boolean) {
    return mutate<Wire.DtbFileResponse>(
      `/api/v1/admin/dtbs/${encodeURIComponent(name)}`,
      {
        method: "PATCH",
        bodyJson: { disabled } satisfies Wire.SetDisabledRequest,
        invalidates: ["dtbs", "boards", "board_editor", "live"],
      },
    );
  },
  deleteDtb(dtbName: string) {
    return mutate<void>(`/api/v1/admin/dtbs/${encodeURIComponent(dtbName)}`, {
      method: "DELETE",
      invalidates: ["dtbs", "boards", "board_editor", "live"],
    });
  },
};

// Apply confirmed mutations immediately, without advancing the SSE cursor.
// Reconciliation keeps the same row reference until a newer event changes it.
export async function mutateDtb<T extends Wire.DtbFileResponse | null>(
  store: AdminStore,
  name: string,
  write: () => Promise<T>,
): Promise<T> {
  const query = store.currentQuery("dtbs");
  const before = store.get("dtbs");
  const active = store.mutationScope();
  const result = await write();
  if (!active() || store.currentQuery("dtbs") !== query) return result;
  const current = store.get("dtbs") ?? [];
  const affected = new Set([name, result?.name ?? name]);
  for (const key of affected) {
    const matches = (row: Wire.DtbFileResponse) => row.name === key;
    if (before?.find(matches) !== current.find(matches)) return result;
  }
  const next = current.filter((row) => !affected.has(row.name));
  if (result) {
    next.push(result);
    next.sort((a, b) => a.name.localeCompare(b.name));
  }
  store.publish("dtbs", next);
  return result;
}
