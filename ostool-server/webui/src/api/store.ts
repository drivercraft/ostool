import { readAuthBootstrap } from "@/auth-session";
import { observeWrites } from "./transport/http";
import { type Capabilities } from "@/types/api.generated";
import { liveTopics, plan, QueryCache, type Scope, type View } from "./queries";
import { EventStream } from "./transport/sse";
import { type Connection, type Envelope, type Resources } from "./contracts";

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
    delete this.data.device_document;
    delete this.errors.device_document;
    this.emit();
    this.syncQueries();
  };
  private filters: Pick<View, "listing" | "editor" | "lease" | "audit"> = {
    listing: null,
    editor: null,
    lease: null,
    audit: null,
  };
  setFilters = <K extends keyof typeof this.filters>(
    key: K,
    filters: View[K],
  ) => {
    const oldView = this.filters.listing?.view;
    this.filters[key] = filters;
    if (oldView !== this.filters.listing?.view) this.resubscribe();
    else this.syncQueries();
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
    this.events.reset();
    this.queries.clearPrivate();
    this.scopeGeneration++;
    if (this.scope !== "site") {
      // Never issue requests for an old user's filters under the new identity.
      this.topics = [];
      this.boardEditorId = null;
      this.deviceDocumentId = null;
      this.filters = { listing: null, editor: null, lease: null, audit: null };
      this.includeSecurity = false;
    }
    this.scope = scope;
    this.identity = identity;
    // Keep branding stable while dropping all previous private projections.
    this.data = { site: this.data.site };
    this.errors = this.errors.site ? { site: this.errors.site } : {};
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
  private events = new EventStream({
    view: () => ({
      scope: this.scope,
      topics: this.topics,
      security: this.includeSecurity,
      boardId: this.boardEditorId,
      listing: this.filters.listing,
    }),
    receive: (event) => this.apply(event),
    reconnect: () => this.restart(),
    status: (status) => {
      if (status === "expired") {
        this.disconnect();
        this.queries.clearPrivate();
        this.scopeGeneration++;
        this.data = {};
        this.errors = {};
      }
      this.connection = status;
      this.emit();
    },
  });
  private connection: Connection = "connecting";
  private errors: Record<string, string> = {};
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
  // A captured scope expires on any identity change, including a logout/login
  // round trip that ultimately returns to the same user.
  private scopeGeneration = 0;
  mutationScope() {
    const generation = this.scopeGeneration;
    return () => this.scope === "admin" && generation === this.scopeGeneration;
  }
  deny(key: keyof Resources, message: string) {
    this.queries.supersede(key);
    delete this.data[key];
    this.errors = { ...this.errors, [key]: message };
    this.emit();
  }
  publish<K extends keyof Resources>(
    key: K,
    value: Resources[K],
    supersede = true,
  ) {
    if (supersede) this.queries.supersede(key);
    else this.queries.invalidate([key]);
    this.data = { ...this.data, [key]: value };
    const { [key]: _, ...remaining } = this.errors;
    this.errors = remaining;
    this.emit();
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
      if (
        error.failure === "replaced" &&
        key === "board_editor" &&
        this.data.board_editor
      ) {
        this.data.board_editor = { ...this.data.board_editor, replaced: true };
      }
      if (error.failure === "denied") {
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
        ...this.filters,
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
    if (!this.events.accept(event)) return;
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
    this.events.close();
  };
  private visibilityChanged = () => {
    clearTimeout(this.hideTimer);
    if (document.visibilityState === "hidden") {
      // HTTP/1.1 tabs compete with navigations for a small per-origin pool.
      // Only multiplexed transports can afford a grace period for quick switches.
      const [navigation] = (performance.getEntriesByType?.("navigation") ??
        []) as PerformanceNavigationTiming[];
      if (
        this.events.browser &&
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
    this.unobserve = observeWrites((invalidates = []) => {
      // A pre-write GET could restore a connection after its DELETE returned 204.
      if (invalidates.includes("board_editor"))
        this.queries.supersede("board_editor");
      this.queries.invalidate([...invalidates]);
    });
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
    this.events.close();
  };
  private resubscribe() {
    if (!this.events.active) return this.syncQueries();
    this.events.close();
    // Retained queries may have missed updates while the old stream was down.
    if (this.connection === "reconnecting") this.queries.sync([]);
    // A replacement stream always starts a fresh snapshot. Mark it connecting
    // even when the previous stream was already recovering so snapshot invalidations
    // are not mistaken for updates on the old connection.
    this.connection = "connecting";
    this.emit();
    this.open();
  }
  private open() {
    if (!this.active || this.suspended) return;
    this.syncQueries();
    this.events.open();
  }
  restart = () => {
    this.events.close();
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
