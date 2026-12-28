import {
  ApiRequestError,
  readResource,
  classifyEditError,
} from "@/api/transport/http";
import { type Capabilities } from "@/types/api.generated";
import type { Resources } from "./contracts";
import type {
  AuditFiltersForInput,
  LeaseFiltersForInput,
  ListFiltersForInput,
  RentalEditorFiltersForInput,
} from "@/types/api.generated";

export type Scope = "site" | "account" | "admin" | "auth/security";
type Topic = keyof Resources;
type Query = {
  key: Topic | "live";
  path: string;
  liveKeys?: string[];
  load: (signal: AbortSignal) => Promise<Partial<Resources>>;
};

const adminPaths = {
  boards: "boards",
  dtbs: "dtbs",
  roles: "roles",
  permissions: "permissions",
  network: "network-interfaces",
  server: "server-config",
  deployment: "deployment",
  account_settings: "account-settings",
  legal_history: "legal-history",
  mail_deliveries: "mail-deliveries",
} as const;
export const liveTopics = new Set<string>([
  "dashboard",
  "runtimes",
  "sessions",
  "power_actions",
  "jobs",
  "loaders",
  "ota",
  "serial",
  "serial_manager",
  "tftp_status",
  "virtual",
]);

function params(filters: object) {
  const search = new URLSearchParams();
  for (const [key, value] of Object.entries(filters))
    if (value != null && value !== "") search.set(key, String(value));
  search.sort();
  return search.size ? "?" + search : "";
}

function direct<K extends Topic>(key: K, path: string): Query {
  return {
    key,
    path,
    load: async (signal) => ({
      [key]: await readResource<Resources[K]>(path, signal),
    }),
  };
}

export interface View {
  capabilities: Partial<Capabilities>;
  scope: Scope;
  topics: string[] | null;
  documentId: string | null;
  boardId: string | null;
  listing:
    | (ListFiltersForInput & { view: NonNullable<ListFiltersForInput["view"]> })
    | null;
  editor: RentalEditorFiltersForInput | null;
  lease: LeaseFiltersForInput | null;
  audit: AuditFiltersForInput | null;
  security: boolean;
  catalog: boolean;
  summaries: boolean;
}

export function plan(view: View): Query[] {
  const { scope, topics, documentId, boardId, listing, editor, lease, audit } =
    view;
  const admin = scope === "admin",
    member = scope === "account";
  const wants = (topic: Topic) => admin && topics?.includes(topic);
  const queries: Query[] = view.capabilities.site
    ? [direct("site", "site")]
    : [];
  if (view.capabilities.site && view.catalog)
    queries.push(direct("device_catalog", "site/devices"));
  if (
    view.capabilities.device_documents &&
    (view.summaries || wants("device_documents"))
  )
    queries.push(direct("device_documents", "site/device-documents"));
  if (
    view.capabilities.device_documents &&
    documentId &&
    (!admin || wants("device_documents"))
  ) {
    const path =
      (admin ? "admin" : "site") +
      "/device-documents/" +
      encodeURIComponent(documentId);
    queries.push({
      key: "device_document",
      path,
      load: async (signal) => {
        try {
          return {
            device_document: await readResource<Resources["device_document"]>(
              path,
              signal,
            ),
          };
        } catch (error) {
          if (error instanceof ApiRequestError && error.status === 404)
            return {
              device_document: { id: documentId, revision: 0, document: null },
            };
          throw error;
        }
      },
    });
  }
  if (member) {
    queries.push({
      key: "profile",
      path: "account",
      load: (signal) => readResource("account", signal),
    });
    if (editor) {
      const path = "account/availability" + params(editor);
      queries.push({
        key: "availability",
        path,
        load: async (signal) => {
          const value = await readResource<
            import("@/types/api.generated").Availability
          >(path, signal);
          return { availability: value.items, availability_query: value.query };
        },
      });
    }
  }
  if (((admin || member) && view.security) || scope === "auth/security") {
    queries.push(direct("security", "auth/security"));
    if (scope !== "auth/security")
      queries.push(direct("security_sessions", "auth/security/sessions"));
  }
  if (listing && (member || wants("listing"))) {
    const { view: resource, ...filters } = listing;
    if (admin || resource !== "users")
      queries.push(
        direct(
          "listing",
          scope + "/" + resource.replace("_", "-") + params(filters),
        ),
      );
  }
  if (!admin) return queries;
  for (const key of Object.keys(adminPaths) as (keyof typeof adminPaths)[])
    if (wants(key)) queries.push(direct(key, "admin/" + adminPaths[key]));
  if (wants("tftp"))
    queries.push({
      key: "tftp",
      path: "admin/tftp",
      load: async (signal) => ({
        tftp: await readResource<Resources["tftp"]>("admin/tftp", signal),
      }),
    });
  if (boardId && wants("board_editor")) {
    const path = "admin/boards/" + encodeURIComponent(boardId);
    queries.push({
      key: "board_editor",
      path,
      load: async (signal) => {
        try {
          const board = await readResource<
            NonNullable<Resources["board_editor"]["board"]>
          >(path, signal);
          if (!view.capabilities.device_connections)
            return { board_editor: { id: boardId, board } };
          const device_connection = await readResource<
            import("@/types/api.generated").DeviceConnection
          >(path + "/device-connection", signal);
          if (
            board.incarnation &&
            device_connection.board_id === boardId &&
            device_connection.incarnation === board.incarnation
          )
            return {
              board_editor: { id: boardId, board, device_connection },
            };
          throw new ApiRequestError(
            "原设备已被替换，请重新打开设备",
            "board_incarnation_conflict",
            409,
          );
        } catch (error) {
          if (error instanceof ApiRequestError && error.status === 404)
            return { board_editor: { id: boardId, board: null } };
          throw error;
        }
      },
    });
  }
  if (editor && wants("rental_editor"))
    queries.push(
      direct("rental_editor", "admin/rentals/editor" + params(editor)),
    );
  if (audit && wants("audit"))
    queries.push(direct("audit", "admin/audits" + params(audit)));
  if (lease && wants("session_history"))
    queries.push(
      direct("session_history", "admin/session-history" + params(lease)),
    );
  const live = topics?.filter((key) => liveTopics.has(key));
  if (live?.length) {
    const path = "admin/live" + params({ topics: live.join(",") });
    queries.push({
      key: "live",
      liveKeys: live,
      path,
      load: (signal) => readResource(path, signal),
    });
  }
  return queries;
}

interface Entry {
  query: Query;
  controller?: AbortController;
  dirty?: boolean;
  failed?: boolean;
  timer?: ReturnType<typeof setTimeout>;
  pushed?: Set<string>;
}

// Keep only the current query per resource. The store retains the last good
// values while a new page loads. Superseded requests can never commit.
export class QueryCache {
  private entries = new Map<string, Entry>();
  constructor(
    private publish: (
      key: Query["key"],
      data: Partial<Resources>,
      error?: {
        message: string;
        failure: ReturnType<typeof classifyEditError>;
      },
    ) => void,
  ) {}

  sync(queries: Query[]) {
    const keep = new Map(queries.map((q) => [q.key, q.path]));
    for (const [key, entry] of this.entries) {
      if (keep.get(entry.query.key) === entry.query.path) continue;
      clearTimeout(entry.timer);
      entry.controller?.abort();
      this.entries.delete(key);
    }
    for (const query of queries) {
      if (this.entries.has(query.key)) continue;
      const entry: Entry = { query };
      this.entries.set(query.key, entry);
      // Most streams deliver the complete runtime snapshot immediately.
      // Fall back to a single GET if startup is slow or streaming is blocked.
      if (query.liveKeys && typeof EventSource !== "undefined") {
        entry.pushed = new Set();
        entry.timer = setTimeout(() => void this.load(entry), 250);
      } else void this.load(entry);
    }
  }

  clearPrivate() {
    const site = this.entries.get("site");
    this.sync(site ? [site.query] : []);
  }

  retryFailed() {
    this.invalidate(
      [...this.entries].filter(([, entry]) => entry.failed).map(([key]) => key),
    );
  }

  // A successful write has already patched this resource locally.
  supersede(key: Topic) {
    const entry = this.entries.get(key);
    if (!entry?.controller) return;
    entry.controller.abort();
    this.finish(entry);
  }

  private finish(entry: Entry) {
    entry.controller = undefined;
    entry.pushed = undefined;
    if (entry.dirty) {
      entry.dirty = false;
      entry.timer = setTimeout(() => void this.load(entry), 50);
    }
  }

  pushed(keys: string[]) {
    const live = this.entries.get("live");
    if (!live?.pushed) return;
    for (const key of keys) live.pushed.add(key);
    if (
      live.timer &&
      live.query.liveKeys?.every((key) => live.pushed?.has(key))
    ) {
      clearTimeout(live.timer);
      live.timer = undefined;
      live.pushed = undefined;
    }
  }

  invalidate(keys?: string[]) {
    const affected = keys && new Set(keys);
    if (affected?.has("security")) affected.add("security_sessions");
    if (affected?.has("device_documents") || affected?.has("device_catalog"))
      affected.add("device_document");
    for (const [key, entry] of this.entries) {
      if (affected && !affected.has(key)) continue;
      if (entry.controller) entry.dirty = true;
      else if (!entry.timer)
        entry.timer = setTimeout(() => void this.load(entry), 50);
    }
  }

  private async load(entry: Entry) {
    entry.timer = undefined;
    const { query } = entry;
    const controller = (entry.controller = new AbortController());
    if (query.key === "live") entry.pushed ??= new Set();
    try {
      // A recreation can split two related reads. Block the old editor before
      // retrying once, even if the retry subsequently fails offline.
      for (let attempt = 0; ; attempt++) {
        try {
          const data = await query.load(controller.signal);
          if (controller.signal.aborted) return;
          for (const key of entry.pushed ?? []) delete data[key as Topic];
          entry.failed = false;
          this.publish(query.key, data);
          return;
        } catch (error) {
          if (controller.signal.aborted) return;
          entry.failed = true;
          const failure = classifyEditError(error);
          this.publish(
            query.key,
            {},
            {
              message: error instanceof Error ? error.message : "数据加载失败",
              failure,
            },
          );
          if (
            failure !== "replaced" ||
            attempt !== 0 ||
            controller.signal.aborted
          )
            return;
        }
      }
    } finally {
      if (!controller.signal.aborted) this.finish(entry);
    }
  }
}
