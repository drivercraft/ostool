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
