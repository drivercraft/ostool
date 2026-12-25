import { isStudio, studioEvents } from "./studio";
import { loginUrl, authSurface, readAuthBootstrap } from "@/auth-session";
import {
  api,
  observeWrites,
  refreshAuth,
  isPublicEdition,
  ApiRequestError,
  type Capabilities,
  type InvalidationTopic,
} from "./client";
import { liveTopics, plan, QueryCache, type Scope } from "./queries";
import { openEventSource } from "./transport/sse";
import { type Connection, type Envelope, type Resources } from "./contracts";
import type { BoardConfig, DtbFileResponse } from "@/types/api";

function reconcile(previous: unknown, next: unknown): unknown {
  if (Object.is(previous, next)) return previous;
  if (Array.isArray(next)) {
    const old = Array.isArray(previous) ? previous : [];
    const key = (value: unknown, index: number) =>
      typeof value === "object" && value !== null
        ? ((value as Record<string, unknown>).id ??
          (value as Record<string, unknown>).mac_address ??
          (value as Record<string, unknown>).name ??
          index)
        : index;
    const byId = new Map(old.map((value, index) => [key(value, index), value]));
    const result = next.map((value, index) =>
      reconcile(byId.get(key(value, index)), value),
    );
    return old.length === result.length &&
      result.every((value, index) => value === old[index])
      ? old
      : result;
  }
  if (next && typeof next === "object") {
    const old =
      previous && typeof previous === "object"
        ? (previous as Record<string, unknown>)
        : {};
    const result = Object.fromEntries(
      Object.entries(next).map(([key, value]) => [
        key,
        reconcile(old[key], value),
      ]),
    );
    return Object.keys(old).length === Object.keys(result).length &&
      Object.keys(result).every((key) => result[key] === old[key])
      ? old
      : result;
  }
  return next;
}

export class AdminStore {
  private topics: string[] | null = null;
  private boardEditorId: string | null = null;
  setTopics = (topics: string[], boardId: string | null = null) => {
    const selected = new Set(topics);
    if (boardId) selected.add("board_editor");
    const next = [...selected].sort();
    const editorChanged = this.boardEditorId !== boardId;
    if (!editorChanged && JSON.stringify(next) === JSON.stringify(this.topics))
      return;
    this.topics = next;
    if (editorChanged) {
      this.boardEditorId = boardId;
      delete this.data.board_editor;
      delete this.errors.board_editor;
      this.emit();
    }
    this.resubscribe();
  };
  private deviceDocumentId: string | null = null;
  setDeviceDocument = (id: string | null) => {
    if (id === this.deviceDocumentId) return;
    this.deviceDocumentId = id;
    this.syncQueries();
  };
  boardSaved(previous: BoardConfig, saved: BoardConfig) {
    if (saved.id !== previous.id) return;
    // Only replace the version we edited. A newer response may already have arrived.
    const editor = this.data.board_editor;
    if (editor?.board !== previous) return;
    this.queries.supersede("board_editor");
    this.merge({ board_editor: { ...editor, board: saved } });
    this.emit();
  }
  private listingFilters: import("@/types/api").ListFilters | null = null;
  setListingFilters = (filters: import("@/types/api").ListFilters | null) => {
    if (JSON.stringify(filters) === JSON.stringify(this.listingFilters)) return;
    const changed = this.listingFilters?.view !== filters?.view;
    this.listingFilters = filters;
    if (changed) this.resubscribe();
    else this.syncQueries();
  };
  private editorFilters: import("@/types/api").RentalEditorFilters | null =
    null;
  setEditorFilters = (
    filters: import("@/types/api").RentalEditorFilters | null,
  ) => {
    if (JSON.stringify(filters) === JSON.stringify(this.editorFilters)) return;
    this.editorFilters = filters;
    this.syncQueries();
  };
  private leaseFilters: import("@/types/api").LeaseFilters | null = null;
  setLeaseFilters = (filters: import("@/types/api").LeaseFilters | null) => {
    if (JSON.stringify(filters) === JSON.stringify(this.leaseFilters)) return;
    this.leaseFilters = filters;
    this.syncQueries();
  };
  private auditFilters: import("@/types/api").AuditFilters | null = null;
  setAuditFilters = (filters: import("@/types/api").AuditFilters | null) => {
    if (JSON.stringify(filters) === JSON.stringify(this.auditFilters)) return;
    this.auditFilters = filters;
    this.syncQueries();
  };
  constructor(
    private scope: Scope = "admin",
    public capabilities: Partial<Capabilities> = readAuthBootstrap()
      ?.capabilities ?? { site: true },
  ) {}
  private identity?: string;
  private includeSecurity = false;
  setScope = (scope: Scope, identity?: string) => {
    if (this.scope === scope && this.identity === identity) return;
    this.close();
    this.queries.clearPrivate();
    this.scope = scope;
    this.identity = identity;
    // Keep branding stable while dropping all previous private projections.
    this.data = { site: this.data.site };
    this.errors = this.errors.site ? { site: this.errors.site } : {};
    this.epoch = "";
    this.revision = 0;
    this.connection = "connecting";
    this.emit();
    this.open();
  };
  setSecurity = (enabled: boolean) => {
    if (enabled === this.includeSecurity) return;
    this.includeSecurity = enabled;
    if (!enabled) {
      delete this.data.security;
      delete this.data.security_sessions;
      const { security, security_sessions, ...remaining } = this.errors;
      this.errors = remaining;
      this.emit();
    }
    this.resubscribe();
  };
  private data: Partial<Resources> = {};
  private listeners = new Set<() => void>();
  private source?: EventSource;
  private stream?: AbortController;
  private epoch = "";
  private revision = 0;
  private connection: Connection = "connecting";
  private errors: Record<string, string> = {};
  private retryTimer?: ReturnType<typeof setTimeout>;
  private retryDelay = 1000;
  private generation = 0;
  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  };
  get = <K extends keyof Resources>(topic: K): Resources[K] | undefined =>
    this.data[topic];
  getConnection = () => this.connection;
  getErrors = () => this.errors;
  // Apply confirmed mutations immediately, without advancing the SSE cursor.
  // Reconciliation keeps the same row reference until a newer event changes it.
  async mutateDtb<T extends DtbFileResponse | null>(
    name: string,
    write: () => Promise<T>,
  ): Promise<T> {
    const before = this.data.dtbs;
    const identity = this.identity;
    const result = await write();
    const current = this.data.dtbs ?? [];
    const affected = new Set([name, result?.name ?? name]);
    if (this.scope !== "admin" || this.identity !== identity) return result;
    for (const key of affected) {
      const matches = (row: DtbFileResponse) => row.name === key;
      if (before?.find(matches) !== current.find(matches)) return result;
    }
    const next = current.filter((row) => !affected.has(row.name));
    if (result) {
      next.push(result);
      next.sort((a, b) => a.name.localeCompare(b.name));
    }
    if (before) this.queries.supersede("dtbs");
    else this.queries.invalidate(["dtbs"]);
    this.data = { ...this.data, dtbs: next };
    this.emit();
    return result;
  }
  private readers = { device_catalog: 0, device_documents: 0 };
  watchPublic = (resource: keyof typeof this.readers) => {
    this.readers[resource]++;
    this.syncQueries();
    return () => {
      this.readers[resource]--;
      this.syncQueries();
    };
  };
  private unobserve?: () => void;
  private queries = new QueryCache((key, data, error) => {
    this.merge(data);
    if (error) {
      if (error.denied) {
        const fields =
          key === "live"
            ? liveTopics
            : key === "profile"
              ? ["profile", "catalog", "personal_tokens", "account_summary"]
              : key === "availability"
                ? ["availability", "availability_query"]
                : [key];
        for (const field of fields) delete this.data[field as keyof Resources];
      }
      this.errors = { ...this.errors, [key]: error.message };
    } else if (key === "live" && this.errors.live) {
      const { live, ...rest } = this.errors;
      this.errors = rest;
    }
    this.emit();
  });
  private syncQueries() {
    if (!this.active || this.suspended) return;
    this.queries.sync(
      plan({
        scope: this.scope,
        topics: this.topics,
        capabilities: this.capabilities,
        boardId: this.boardEditorId,
        documentId: this.deviceDocumentId,
        listing: this.listingFilters,
        editor: this.editorFilters,
        audit: this.auditFilters,
        lease: this.leaseFilters,
        security: this.includeSecurity,
        catalog: this.readers.device_catalog > 0,
        summaries: this.readers.device_documents > 0,
      }),
    );
  }
  private refreshOnNetwork = () => this.queries.invalidate();
  private onFocus = () => {
    if (this.connection === "reconnecting") this.refreshOnNetwork();
    else this.queries.retryFailed();
  };
  private emit() {
    this.listeners.forEach((fn) => fn());
  }
  apply = (event: Envelope) => {
    if (
      event.kind === "update" &&
      (event.epoch !== this.epoch || event.revision !== this.revision + 1)
    ) {
      if (event.epoch === this.epoch && event.revision <= this.revision) return;
      this.restart();
      return;
    }
    this.epoch = event.epoch;
    this.revision = event.revision;
    const keys = Object.keys(event.data);
    // Filtered updates advance the shared cursor without changing this page.
    if (
      event.kind === "update" &&
      this.connection === "connected" &&
      !keys.length &&
      !event.invalidated?.length
    )
      return;
    this.queries.pushed(keys);
    this.merge(event.data);
    if (
      this.errors.live &&
      this.topics
        ?.filter((key) => liveTopics.has(key))
        .every((key) => key in event.data)
    ) {
      const { live, ...rest } = this.errors;
      this.errors = rest;
    }
    // Only a fresh subscription has already started its REST reads. A snapshot
    // on an existing stream can replace updates lost to a replay gap.
    if (
      event.invalidated?.length &&
      (event.kind === "update" || this.connection !== "connecting")
    )
      this.queries.invalidate(event.invalidated);
    if (event.kind === "snapshot") this.queries.retryFailed();
    this.connection = "connected";
    this.retryDelay = 1000;
    this.emit();
  };
  private merge(values: Partial<Resources>) {
    if (!Object.keys(values).length) return;
    const data = { ...this.data } as Record<string, unknown>;
    const errors = { ...this.errors };
    for (const [topic, value] of Object.entries(values)) {
      if (value && typeof value === "object" && "error" in value) {
        errors[topic] = String(value.error);
        continue;
      }
      delete errors[topic];
      data[topic] = reconcile(data[topic], value);
    }
    this.data = data as Partial<Resources>;
    this.errors = reconcile(this.errors, errors) as Record<string, string>;
  }
  private active = false;
  private suspended = false;
  private hideTimer?: ReturnType<typeof setTimeout>;
  private suspend = () => {
    clearTimeout(this.hideTimer);
    this.suspended = true;
    this.queries.sync([]);
    this.close();
  };
  private visibilityChanged = () => {
    clearTimeout(this.hideTimer);
    if (document.visibilityState === "hidden") {
      // HTTP/1.1 tabs compete with navigations for a small per-origin pool.
      // Only multiplexed transports can afford a grace period for quick switches.
      const [navigation] = (performance.getEntriesByType?.("navigation") ??
        []) as PerformanceNavigationTiming[];
      if (
        this.source &&
        ["h2", "h3"].includes(navigation?.nextHopProtocol ?? "")
      ) {
        this.hideTimer = setTimeout(this.suspend, 15000);
      } else {
        this.suspend();
      }
    } else if (this.suspended) {
      this.suspended = false;
      this.connection = "connecting";
      this.emit();
      // Revalidate active REST queries and resume live updates.
      this.open();
    }
  };
  connect = () => {
    if (this.active) return;
    this.active = true;
    this.unobserve = observeWrites(
      (invalidates?: readonly InvalidationTopic[]) =>
        this.queries.invalidate(invalidates ? [...invalidates] : []),
    );
    window.addEventListener("online", this.refreshOnNetwork);
    window.addEventListener("focus", this.onFocus);
    document.addEventListener("visibilitychange", this.visibilityChanged);
    window.addEventListener("pagehide", this.suspend);
    window.addEventListener("pageshow", this.visibilityChanged);
    this.visibilityChanged();
    this.open();
  };
  disconnect = () => {
    this.active = false;
    this.queries.sync([]);
    this.unobserve?.();
    window.removeEventListener("online", this.refreshOnNetwork);
    window.removeEventListener("focus", this.onFocus);
    this.suspended = false;
    clearTimeout(this.hideTimer);
    document.removeEventListener("visibilitychange", this.visibilityChanged);
    window.removeEventListener("pagehide", this.suspend);
    window.removeEventListener("pageshow", this.visibilityChanged);
    this.close();
  };
  private resubscribe() {
    if (!this.source && !this.stream && !this.retryTimer)
      return this.syncQueries();
    this.close();
    // Retained queries may have missed updates while the old stream was down.
    if (this.connection === "reconnecting") this.queries.sync([]);
    // A replacement stream always starts a fresh snapshot. Mark it connecting
    // even when the previous stream was already recovering so snapshot invalidations
    // are not mistaken for updates on the old connection.
    this.connection = "connecting";
    this.emit();
    this.open();
  }
  private open(cursor = "") {
    if (!this.active || this.suspended || this.source || this.stream) return;
    this.syncQueries();
    const parameters = new URLSearchParams();
    const privateView = this.scope === "account" || this.scope === "admin";
    if (this.scope === "account" || this.scope === "auth/security")
      parameters.set("include_site", "1");
    if (privateView && this.includeSecurity)
      parameters.set("include_security", "1");
    if (this.scope === "admin" && this.topics)
      parameters.set("topics", this.topics.join(","));
    if (isPublicEdition() && this.scope !== "site")
      parameters.set("surface", authSurface());
    if (privateView && this.listingFilters)
      parameters.set("list_view", this.listingFilters.view);
    if (this.scope === "admin" && this.boardEditorId)
      parameters.set("board_editor_id", this.boardEditorId);
    const url =
      "/api/v1/" +
      this.scope +
      "/events" +
      (parameters.size ? "?" + parameters : "");
    if (isStudio) {
      const stream = (this.stream = new AbortController());
      void studioEvents(url, stream.signal, cursor, (data, id) => {
        // Request a fresh snapshot if parsing or applying an event fails.
        cursor = "";
        this.apply(JSON.parse(data));
        cursor = id;
      }).then((connection) => {
        if (stream.signal.aborted) return;
        if (connection === "expired") {
          this.disconnect();
          this.queries.clearPrivate();
          this.data = {};
          this.errors = {};
        } else {
          this.close();
          this.retry(cursor);
        }
        this.connection = connection;
        this.emit();
      });
      return;
    }

    if (typeof EventSource === "undefined") {
      this.connection = "reconnecting";
      this.emit();
      return;
    }
    try {
      const receive = (event: MessageEvent) => {
        if (this.source !== source) return;
        try {
          this.apply(JSON.parse(event.data));
        } catch {
          this.restart();
        }
      };
      const source = openEventSource(url, {
        onSnapshot: receive,
        onUpdate: receive,
        onExpired: () => {
          void this.recover(source, true);
        },
        onError: (source) => {
          if (this.source !== source) return;
          this.connection = "reconnecting";
          this.emit();
          if (source.readyState === EventSource.CLOSED) {
            if (isPublicEdition() && this.scope !== "site") {
              void this.recover(source, false);
            } else {
              this.close();
              this.retry();
            }
          }
        },
      });
      this.source = source;
    } catch {
      this.connection = "reconnecting";
      this.emit();
      this.retry();
      return;
    }
  }
  private retry(cursor = "") {
    const generation = this.generation;
    this.retryTimer = setTimeout(() => {
      this.retryTimer = undefined;
      if (generation === this.generation) this.open(cursor);
    }, this.retryDelay);
    this.retryDelay = Math.min(this.retryDelay * 2, 30000);
  }
  private async recover(source: EventSource, refresh: boolean) {
    if (this.source !== source) return;
    this.close();
    const generation = this.generation;
    this.connection = "reconnecting";
    this.emit();
    try {
      if (refresh) await refreshAuth();
      const user = await api.me();
      if (generation !== this.generation) return;
      if (this.scope === "admin" && !(user.can_access_admin ?? user.is_admin)) {
        window.location.assign("/qcl/login");
        return;
      }
      if (refresh) this.open();
      else this.retry();
    } catch (error) {
      if (generation !== this.generation) return;
      if (error instanceof ApiRequestError && error.status === 401) {
        window.location.assign(loginUrl(authSurface()));
      } else {
        // A restart/outage must not erase a valid persistent login or editor draft.
        this.retry();
      }
    }
  }
  private close() {
    this.stream?.abort();
    this.stream = undefined;
    ++this.generation;
    clearTimeout(this.retryTimer);
    this.retryTimer = undefined;
    this.source?.close();
    this.source = undefined;
  }
  restart = () => {
    this.close();
    this.queries.retryFailed();
    this.connection = "reconnecting";
    this.emit();
    this.open();
  };
  /** Refresh only visible resources after an acknowledged cancellation. */
  refresh = (topics: string[] = ["live"]) => {
    this.queries.invalidate(topics);
  };
}
