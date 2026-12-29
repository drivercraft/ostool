import { authSurface } from "@/auth-session";
import { older } from "./versions";
import {
  QueryClient,
  queryOptions,
  replaceEqualDeep,
  type QueryKey,
} from "@tanstack/react-query";
import { isStudio } from "./studio";
import {
  ApiRequestError,
  readResource,
  classifyEditError,
} from "@/api/transport/http";
import type { Resources } from "./contracts";
import type {
  AuditFiltersForInput,
  Capabilities,
  DeviceConnection,
  LeaseFiltersForInput,
  ListFiltersForInput,
  RentalEditorFiltersForInput,
} from "@/types/api.generated";

export type Scope = "site" | "account" | "admin" | "auth/security";
export type Topic = keyof Resources;
type Resource =
  | {
      key: Topic;
      path: string;
      load: (signal: AbortSignal) => Promise<Snapshot>;
    }
  | { key: "live"; path: string; liveKeys: string[] };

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

function direct<K extends Topic>(key: K, path: string): Resource {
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

export type Prefix = readonly [Scope, string | undefined, number];
export type Snapshot = Partial<Resources> & {
  issues?: Record<string, string>;
  pushed?: Record<string, string>;
};

export function createQueryClient() {
  return new QueryClient({
    defaultOptions: {
      queries: {
        staleTime: Infinity,
        networkMode: "always",
        structuralSharing: shareSnapshot,
        refetchOnWindowFocus: false,
        refetchOnReconnect: false,
        retry: (count, error) =>
          count < 1 &&
          error instanceof ApiRequestError &&
          [408, 502, 504].includes(error.status),
      },
      mutations: { retry: false, gcTime: 0, networkMode: "always" },
    },
  });
}

export function owner(topic: string) {
  if (liveTopics.has(topic)) return "live";
  if (["catalog", "personal_tokens", "account_summary"].includes(topic))
    return "profile";
  if (topic === "availability_query") return "availability";
  return topic;
}

export function resourceKey(prefix: Prefix, topic: string, path = "") {
  const key = owner(topic);
  const scope: Prefix = key === "site" ? ["site", undefined, 0] : prefix;
  const selection =
    path.includes("?") ||
    ["board_editor", "device_document", "listing"].includes(key)
      ? path
      : "";
  return [...scope, key, selection] as const;
}

export function resourceOptions(view: View, prefix: Prefix) {
  return resources(view).map((resource) => resourceOption(resource, prefix));
}

const security = direct("security", "auth/security");
export function securityOptions(prefix: Prefix) {
  return resourceOption(security, prefix);
}

export function denied(client: QueryClient, key: string, message: string) {
  void client.invalidateQueries(
    { queryKey: [authSurface(), "identity"] },
    { cancelRefetch: false },
  );
  return { issues: { [key]: message } };
}

function resourceOption(resource: Resource, prefix: Prefix) {
  const { key, path } = resource;
  const queryKey = resourceKey(prefix, key, path);
  return queryOptions<unknown>({
    queryKey,
    meta: key === "live" ? { liveKeys: resource.liveKeys } : undefined,
    // Re-entered pages must not reuse a snapshot that missed notifications.
    gcTime: 0,
    ...(key === "board_editor" ? { retry: false } : {}),
    queryFn: async ({ client, signal }): Promise<Snapshot> => {
      try {
        if (key === "live")
          return await liveSnapshot(
            client,
            queryKey,
            resource.liveKeys,
            signal,
          );
        return await resource.load(signal);
      } catch (error) {
        signal.throwIfAborted();
        const failure = classifyEditError(error);
        if (failure === "denied")
          return denied(client, key, (error as Error).message);
        if (failure !== "replaced" || key !== "board_editor") throw error;
        // A recreation can split two GETs. Freeze the old form before one
        // authoritative reread, even when the second read fails.
        client.setQueryData<Snapshot>(queryKey, (old) =>
          old?.board_editor
            ? { board_editor: { ...old.board_editor, replaced: true } }
            : old,
        );
        try {
          return await resource.load(signal);
        } catch (second) {
          if (classifyEditError(second) === "denied")
            return denied(client, key, (second as Error).message);
          throw second;
        }
      }
    },
  });
}

function resources(view: View): Resource[] {
  const { scope, topics, documentId, boardId, listing, editor, lease, audit } =
    view;
  const admin = scope === "admin",
    member = scope === "account";
  const wants = (topic: Topic) => admin && topics?.includes(topic);
  const queries: Resource[] = view.capabilities.site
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
      load: (signal) =>
        readResource<import("@/types/api.generated").AccountOverview>(
          "account",
          signal,
        ),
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
    queries.push(security);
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
  if (wants("tftp")) queries.push(direct("tftp", "admin/tftp"));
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
          if (board.id !== boardId)
            throw new ApiRequestError(
              "原设备已被替换，请重新打开设备",
              "board_incarnation_conflict",
              409,
            );
          if (!view.capabilities.device_connections)
            return { board_editor: { id: boardId, board } };
          const device_connection = await readResource<DeviceConnection>(
            path + "/device-connection",
            signal,
          );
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
  if (live?.length) queries.push(liveResource(live));
  return queries;
}

function liveResource(liveKeys: string[]) {
  return {
    key: "live" as const,
    path: "admin/live" + params({ topics: liveKeys.join(",") }),
    liveKeys,
  };
}

// Keep the aggregate key. A partial push satisfies only the fields it carried.
// Include missing fields from a cancelled bootstrap read.
export function refreshLive(
  client: QueryClient,
  prefix: Prefix,
  topics: string[],
  fields: Set<string>,
) {
  const resource = liveResource(
    topics.filter((topic) => liveTopics.has(topic)),
  );
  const key = resourceKey(prefix, resource.key, resource.path);
  const current = client.getQueryData<Snapshot>(key);
  const liveKeys = resource.liveKeys.filter(
    (field) => fields.has(field) || !current || !(field in current),
  );
  void client.invalidateQueries({
    queryKey: key,
    exact: true,
    refetchType: "none",
  });
  void client.prefetchQuery(resourceOption({ ...resource, liveKeys }, prefix));
}

// A push can arrive while waiting for the first frame or during the fallback GET.
// Compare the event cursor per field, including pushes identical to the old value.
async function liveSnapshot(
  client: QueryClient,
  key: QueryKey,
  topics: string[],
  signal: AbortSignal,
): Promise<Snapshot> {
  const current = () => client.getQueryData<Snapshot>(key);
  const before = current();
  const missing = () =>
    topics.filter(
      (topic) => current()?.pushed?.[topic] === before?.pushed?.[topic],
    );
  if (!before && (isStudio || typeof EventSource !== "undefined")) {
    await new Promise<void>((resolve) => {
      const timer = setTimeout(resolve, 250);
      signal.addEventListener(
        "abort",
        () => {
          clearTimeout(timer);
          resolve();
        },
        { once: true },
      );
    });
    signal.throwIfAborted();
  }
  const wanted = missing();
  if (!wanted.length) return current() ?? {};
  const result = await readResource<Partial<Resources>>(
    "admin/live" + params({ topics: wanted.join(",") }),
    signal,
  );
  signal.throwIfAborted();
  const remaining = new Set(missing());
  return mergeFields(
    current(),
    Object.fromEntries(
      Object.entries(result).filter(([topic]) => remaining.has(topic)),
    ),
  );
}

export function mergeFields(
  previous: Snapshot | undefined,
  fields: Partial<Resources>,
  cursor?: string,
): Snapshot {
  const next: Snapshot = { ...previous };
  const issues = { ...previous?.issues };
  for (const [topic, value] of Object.entries(fields)) {
    if (value && typeof value === "object" && "error" in value) {
      issues[topic] = String(value.error);
      continue;
    }
    delete issues[topic];
    Object.assign(next, { [topic]: value });
    if (cursor && liveTopics.has(topic))
      next.pushed = { ...next.pushed, [topic]: cursor };
  }
  if (Object.keys(issues).length) next.issues = issues;
  else delete next.issues;
  return next;
}

export function connectionSaved(
  current: Snapshot | undefined,
  saved: DeviceConnection,
  expectedRevision: number,
) {
  const editor = current?.board_editor;
  if (
    !editor?.board ||
    editor.replaced ||
    editor.board.id !== saved.board_id ||
    editor.board.incarnation !== saved.incarnation ||
    editor.device_connection?.revision !== expectedRevision ||
    saved.revision <= expectedRevision
  )
    return undefined;
  return { ...current, board_editor: { ...editor, device_connection: saved } };
}

function shareSnapshot(previous: unknown, incoming: unknown) {
  const old = previous as Snapshot | undefined;
  const next = incoming as Snapshot;
  if (!old || !next) return next;
  const a = old.board_editor,
    b = next.board_editor;
  if (a?.board && b?.board && a.board.incarnation === b.board.incarnation) {
    return replaceEqualDeep(old, {
      ...next,
      board_editor: {
        ...b,
        board: older(b.board, a.board) ? a.board : b.board,
        device_connection:
          a.device_connection &&
          b.device_connection &&
          older(b.device_connection, a.device_connection)
            ? a.device_connection
            : b.device_connection,
      },
    });
  }
  if (old.boards && next.boards) {
    const known = new Map(old.boards.map((row) => [row.id, row]));
    return {
      ...next,
      boards: next.boards.map((board) => {
        const prior = known.get(board.id);
        if (!prior) return board;
        return older(board, prior) ? prior : replaceEqualDeep(prior, board);
      }),
    };
  }
  if (old.roles && next.roles) {
    const roles = new Map(old.roles.map((row) => [row.id, row]));
    return replaceEqualDeep(old, {
      ...next,
      roles: next.roles.map((role) => {
        const prior = roles.get(role.id);
        return prior && older(role, prior) ? prior : role;
      }),
    });
  }
  if (old.dtbs && next.dtbs) {
    const files = new Map(old.dtbs.map((row) => [row.name, row]));
    const rows = next.dtbs.map((row) =>
      replaceEqualDeep(files.get(row.name), row),
    );
    return rows.length === old.dtbs.length &&
      rows.every((row, i) => row === old.dtbs![i]) &&
      !old.issues &&
      !next.issues
      ? old
      : { ...next, dtbs: rows };
  }
  for (const field of [
    "device_document",
    "site",
    "tftp",
    "server",
    "account_settings",
  ] as const) {
    const prior = old[field],
      value = next[field];
    if (prior && value && older(value, prior)) return old;
  }
  return replaceEqualDeep(old, next);
}
