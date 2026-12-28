import { authSurface, readAuthBootstrap } from "@/auth-session";
import { QueriesObserver, hashKey, type QueryKey } from "@tanstack/react-query";
import { type Capabilities } from "@/types/api.generated";
import {
  createQueryClient,
  denied,
  mergeFields,
  owner,
  resourceKey,
  resourceOptions,
  type Prefix,
  type Scope,
  type Snapshot,
  type Topic,
  type View,
} from "./queries";
import { EventStream } from "./transport/sse";
import type { Connection, Envelope, Resources } from "./contracts";

export class AdminStore {
  readonly client = createQueryClient();
  private observer = new QueriesObserver(this.client, []);
  private options: ReturnType<typeof resourceOptions> = [];
  private unsubscribe?: () => void;
  private scopeGeneration = 0;
  private identity?: string;
  private includeSecurity = false;
  get prefix(): Prefix {
    return [this.scope, this.identity, this.scopeGeneration];
  }
  option(topic: string) {
    return this.options.find((option) => option.queryKey[3] === owner(topic));
  }
  private key(topic: string) {
    const resource = owner(topic);
    return (
      this.option(resource)?.queryKey ?? resourceKey(this.prefix, resource)
    );
  }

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
      this.client.removeQueries({ queryKey: this.key("board_editor") });
      this.boardEditorId = boardId;
    }
    this.resubscribe();
  };
  private deviceDocumentId: string | null = null;
  setDeviceDocument = (id: string | null) => {
    if (id === this.deviceDocumentId) return;
    this.client.removeQueries({ queryKey: this.key("device_document") });
    this.deviceDocumentId = id;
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
  setScope = (scope: Scope, identity?: string) => {
    if (this.scope === scope && this.identity === identity) return;
    this.clearScope();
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
    this.connection = "connecting";
    this.emit();
    this.open();
  };
  setSecurity = (enabled: boolean) => {
    if (enabled === this.includeSecurity) return;
    this.includeSecurity = enabled;
    if (!enabled)
      for (const key of ["security", "security_sessions"])
        this.client.removeQueries({ queryKey: this.key(key) });
    this.resubscribe();
  };
  private clearScope() {
    const prefix = this.prefix;
    this.scopeGeneration++;
    this.events.reset();
    this.observer.setQueries([]);
    this.options = [];
    this.invalidations.clear();
    const privateQueries = {
      queryKey: prefix,
      predicate: (query: { queryKey: QueryKey }) =>
        query.queryKey[3] !== "site",
    };
    void this.client.cancelQueries(privateQueries);
    this.client.removeQueries(privateQueries);
  }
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
    authenticated: (user) =>
      this.client.setQueriesData(
        { queryKey: [authSurface(), "identity"] },
        user,
      ),
    status: (status) => {
      if (status === "expired") {
        this.disconnect();
        this.clearScope();
      }
      this.connection = status;
      this.emit();
    },
  });
  private connection: Connection = "connecting";
  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  };
  get = <K extends Topic>(topic: K): Resources[K] | undefined =>
    this.client.getQueryData<Partial<Resources>>(this.key(topic))?.[topic];
  getConnection = () => this.connection;
  get subscription() {
    return this.connection === "connected"
      ? this.events.subscription
      : undefined;
  }
  getErrors = () => {
    const errors: Record<string, string> = {};
    for (const query of this.client.getQueryCache().getAll()) {
      const topic = String(query.queryKey[3]);
      if (query.queryHash !== hashKey(this.key(topic))) continue;
      Object.assign(errors, (query.state.data as Snapshot | undefined)?.issues);
      if (query.state.error) errors[topic] = query.state.error.message;
    }
    return errors;
  };
  mutationScope() {
    const generation = this.scopeGeneration;
    return () => generation === this.scopeGeneration;
  }
  editingBoard(id: string) {
    return this.boardEditorId === id;
  }
  confirmDelete(id: string) {
    // A 204 is not a snapshot. Retain any newer version until the joint GET
    // or a complete event replaces the editor, including this pending flag.
    const editor = this.get("board_editor");
    if (editor?.id === id) {
      this.client.setQueryData(this.key("board_editor"), {
        board_editor: { ...editor, confirmingDelete: true },
      });
    }
  }
  cancel(topic: Topic) {
    return this.client.cancelQueries({
      queryKey: this.key(topic),
      exact: true,
    });
  }
  deny(topic: Topic, message: string) {
    void this.cancel(topic);
    this.client.setQueryData<Snapshot>(
      this.key(topic),
      denied(this.client, topic, message),
    );
    this.emit();
  }
  publish<K extends Topic>(topic: K, value: Resources[K], supersede = true) {
    if (supersede) void this.cancel(topic);
    this.client.setQueryData<Snapshot>(this.key(topic), (previous) =>
      mergeFields(previous, { [topic]: value }),
    );
    if (!supersede) this.refresh([topic]);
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
  private syncQueries() {
    if (!this.active || this.suspended) return;
    this.options = resourceOptions(
      {
        scope: this.scope,
        topics: this.topics,
        capabilities: this.capabilities,
        boardId: this.boardEditorId,
        documentId: this.deviceDocumentId,
        ...this.filters,
        security: this.includeSecurity,
        catalog: this.readers.device_catalog > 0,
        summaries: this.readers.device_documents > 0,
      },
      this.prefix,
    );
    this.observer.setQueries(this.options);
    this.emit();
  }
  private emit() {
    this.listeners.forEach((fn) => fn());
  }
  apply = (event: Envelope) => {
    if (!this.events.accept(event)) return;
    const entries = Object.entries(event.data);
    if (
      event.kind === "update" &&
      this.connection === "connected" &&
      !entries.length &&
      !event.invalidated?.length
    )
      return;
    const groups = new Map<string, Partial<Resources>>();
    for (const [topic, value] of entries) {
      const key = owner(topic);
      if (key === "board_editor") {
        const editor = event.data.board_editor;
        if (
          !editor ||
          editor.id !== this.boardEditorId ||
          (editor.board && editor.board.id !== editor.id)
        )
          continue;
        if (
          editor.device_connection &&
          (editor.device_connection.board_id !== editor.id ||
            editor.device_connection.incarnation !== editor.board?.incarnation)
        ) {
          this.refresh(["board_editor"]);
          continue;
        }
      }
      const fields = groups.get(key) ?? {};
      Object.assign(fields, { [topic]: value });
      groups.set(key, fields);
    }
    for (const [key, fields] of groups) {
      if (key !== "live")
        void this.client.cancelQueries({ queryKey: this.key(key) });
      this.client.setQueryData<Snapshot>(this.key(key), (previous) =>
        mergeFields(previous, fields, event.epoch + ":" + event.revision),
      );
    }
    if (
      event.invalidated?.length &&
      (event.kind === "update" || this.connection !== "connecting")
    )
      this.refresh(
        event.invalidated.filter((topic) => !groups.has(owner(topic))),
      );
    if (event.kind === "snapshot") this.retryFailed();
    this.connection = "connected";
    this.emit();
  };
  private retryFailed = () => {
    void this.client.refetchQueries(
      {
        type: "active",
        predicate: (q) =>
          q.state.status === "error" && this.visible(q.queryKey),
      },
      { cancelRefetch: false },
    );
  };
  private visible(key: QueryKey) {
    return this.options.some(
      (option) =>
        option.queryKey[3] === key[3] && option.queryKey[4] === key[4],
    );
  }
  // Batch synchronous event and mutation notifications, leaving request
  // deduplication and cancellation to TanStack Query.
  private invalidations = new Set<string>();
  refresh = (topics: readonly string[] = ["live"]) => {
    if (!this.active || this.suspended || !topics.length) return;
    const scheduled = this.invalidations.size > 0;
    for (const topic of topics) this.invalidations.add(owner(topic));
    if (scheduled) return;
    const current = this.mutationScope();
    queueMicrotask(() => {
      if (!current()) return;
      const affected = this.invalidations;
      this.invalidations = new Set();
      if (affected.has("security")) affected.add("security_sessions");
      if (affected.has("device_documents") || affected.has("device_catalog"))
        affected.add("device_document");
      void this.client.invalidateQueries(
        {
          type: "active",
          predicate: (query) =>
            affected.has(String(query.queryKey[3])) &&
            this.visible(query.queryKey),
        },
        { cancelRefetch: false },
      );
    });
  };
  private active = false;
  private suspended = false;
  private hideTimer?: ReturnType<typeof setTimeout>;
  private suspend = () => {
    clearTimeout(this.hideTimer);
    this.suspended = true;
    // Keep the mounted editor's snapshot while releasing the HTTP connection.
    this.observer.setQueries(
      this.options.map((option) => ({ ...option, enabled: false })),
    );
    void this.client.cancelQueries({
      predicate: (q) => this.visible(q.queryKey),
    });
    void this.client.invalidateQueries({
      predicate: (q) => this.visible(q.queryKey),
      refetchType: "none",
    });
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
    this.unsubscribe = this.observer.subscribe(() => this.emit());
    document.addEventListener("visibilitychange", this.visibilityChanged);
    window.addEventListener("pagehide", this.suspend);
    window.addEventListener("pageshow", this.visibilityChanged);
    this.visibilityChanged();
    this.open();
  };
  disconnect = () => {
    this.active = false;
    this.observer.setQueries([]);
    void this.client.invalidateQueries({
      predicate: (q) => this.visible(q.queryKey),
      refetchType: "none",
    });
    this.unsubscribe?.();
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
    if (this.connection === "reconnecting") {
      this.observer.setQueries([]);
      void this.client.invalidateQueries({
        predicate: (q) => this.visible(q.queryKey),
        refetchType: "none",
      });
    }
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
    this.retryFailed();
    this.connection = "reconnecting";
    this.emit();
    this.open();
  };
}
