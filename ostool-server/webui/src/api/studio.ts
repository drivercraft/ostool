import { createParser } from "eventsource-parser";

export const isStudio = !!document.querySelector('meta[name="ostool-studio"]');

// The tab credential comes from a one-use, same-origin form exchange.
export function studioHeaders(headers = new Headers()) {
  if (!isStudio) return headers;
  let token: string | null = null;
  try {
    token = sessionStorage.getItem("ostool.studio");
  } catch {
    return headers;
  }
  if (token) headers.set("authorization", "Bearer " + token);
  return headers;
}

// Native EventSource cannot send Authorization. Read the same SSE stream with
// fetch in Studio and preserve its cursor on reconnect.
export async function studioEvents(
  url: string,
  signal: AbortSignal,
  cursor: string,
  receive: (data: string, cursor: string) => void,
): Promise<"expired" | "reconnecting"> {
  try {
    const headers = studioHeaders();
    if (cursor) headers.set("last-event-id", cursor);
    const response = await fetch(url, { headers, signal });
    if (response.status === 401 || response.status === 403) return "expired";
    if (!response.ok || !response.body) return "reconnecting";
    const reader = response.body
      .pipeThrough(new TextDecoderStream(), { signal })
      .getReader();
    let expired = false;
    const parser = createParser({
      onEvent({ event, data, id }) {
        if (expired || signal.aborted) return;
        if (event === "auth-expired") {
          expired = true;
          return;
        }
        cursor = id ?? cursor;
        receive(data, cursor);
      },
    });
    try {
      while (!signal.aborted && !expired) {
        const chunk = await reader.read();
        if (chunk.done) break;
        parser.feed(chunk.value);
      }
      if (expired) return "expired";
    } finally {
      await reader.cancel().catch(() => {});
    }
  } catch {
    // EventStream owns retry timing and ignores aborted subscriptions.
  }
  return "reconnecting";
}
