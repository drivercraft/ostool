import { decodeEnvelope } from "./wire";
import { isStudio, studioEvents } from "../studio";
import { authSurface, loginUrl } from "@/auth-session";
import { refreshAuth, isPublicEdition, ApiRequestError } from "./http";
import { accounts } from "../resources/accounts";
import type { AuthUser } from "@/types/api.generated";
import type { Connection, Envelope } from "../contracts";
import type { View } from "../queries";

type Subscription = Pick<
  View,
  "scope" | "topics" | "security" | "boardId" | "listing"
>;

export class EventStream {
  private source?: EventSource;
  private stream?: AbortController;
  private retryTimer?: ReturnType<typeof setTimeout>;
  private retryDelay = 1000;
  private generation = 0;
  private epoch = "";
  private revision = 0;
  constructor(
    private handlers: {
      view: () => Subscription;
      receive: (event: Envelope) => void;
      reconnect: () => void;
      authenticated: (user: AuthUser) => void;
      status: (status: Connection) => void;
    },
  ) {}
  get subscription() {
    return this.source ?? this.stream;
  }
  get active() {
    return !!(this.source || this.stream || this.retryTimer);
  }
  get browser() {
    return !!this.source;
  }
  reset() {
    this.close();
    this.epoch = "";
    this.revision = 0;
  }
  matchesCursor(event: Envelope) {
    return this.epoch === event.epoch && this.revision === event.revision;
  }
  accept(event: Envelope) {
    if (
      event.kind === "update" &&
      (event.epoch !== this.epoch || event.revision !== this.revision + 1)
    ) {
      if (event.epoch !== this.epoch || event.revision > this.revision)
        this.handlers.reconnect();
      return false;
    }
    this.epoch = event.epoch;
    this.revision = event.revision;
    this.retryDelay = 1000;
    return true;
  }
  open(cursor = "") {
    if (this.source || this.stream) return;
    const view = this.handlers.view();
    const url = eventsUrl(view);
    if (isStudio) {
      const stream = (this.stream = new AbortController());
      void studioEvents(url, stream.signal, cursor, (data, id) => {
        if (stream.signal.aborted) return;
        // Request a fresh snapshot if parsing or applying an event fails.
        cursor = "";
        this.handlers.receive(decodeEnvelope(data));
        cursor = id;
      }).then((connection) => {
        if (stream.signal.aborted) return;
        if (connection !== "expired") {
          this.close();
          this.retry(cursor);
        }
        this.handlers.status(connection);
      });
      return;
    }

    if (typeof EventSource === "undefined") {
      this.handlers.status("reconnecting");
      return;
    }
    try {
      const receive = (event: MessageEvent) => {
        if (this.source !== source) return;
        try {
          this.handlers.receive(decodeEnvelope(event.data));
        } catch {
          this.handlers.reconnect();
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
          this.handlers.status("reconnecting");
          if (source.readyState === EventSource.CLOSED) {
            if (isPublicEdition() && view.scope !== "site") {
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
      this.handlers.status("reconnecting");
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
    this.handlers.status("reconnecting");
    try {
      if (refresh) await refreshAuth();
      const user = await accounts.me();
      if (generation !== this.generation) return;
      if (
        this.handlers.view().scope === "admin" &&
        !(user.can_access_admin ?? user.is_admin)
      ) {
        window.location.assign("/qcl/login");
        return;
      }
      this.handlers.authenticated(user);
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
  close() {
    this.stream?.abort();
    this.stream = undefined;
    ++this.generation;
    clearTimeout(this.retryTimer);
    this.retryTimer = undefined;
    this.source?.close();
    this.source = undefined;
  }
}

function eventsUrl(view: Subscription) {
  const parameters = new URLSearchParams();
  const privateView = view.scope === "account" || view.scope === "admin";
  if (view.scope === "account" || view.scope === "auth/security")
    parameters.set("include_site", "1");
  if (privateView && view.security) parameters.set("include_security", "1");
  if (view.scope === "admin" && view.topics)
    parameters.set("topics", view.topics.join(","));
  if (isPublicEdition() && view.scope !== "site")
    parameters.set("surface", authSurface());
  if (privateView && view.listing)
    parameters.set("list_view", view.listing.view);
  if (view.scope === "admin" && view.boardId)
    parameters.set("board_editor_id", view.boardId);
  return (
    "/api/v1/" +
    view.scope +
    "/events" +
    (parameters.size ? "?" + parameters : "")
  );
}

export type EventSourceHandlers = {
  onSnapshot: (event: MessageEvent) => void;
  onUpdate: (event: MessageEvent) => void;
  onExpired: () => void;
  onError: (source: EventSource) => void;
};

/** Creates the browser SSE transport and keeps event wiring out of the store. */
export function openEventSource(
  url: string,
  handlers: EventSourceHandlers,
): EventSource {
  const source = new EventSource(url);
  source.addEventListener("snapshot", handlers.onSnapshot as EventListener);
  source.addEventListener("update", handlers.onUpdate as EventListener);
  source.addEventListener("auth-expired", handlers.onExpired);
  source.onerror = () => handlers.onError(source);
  return source;
}
