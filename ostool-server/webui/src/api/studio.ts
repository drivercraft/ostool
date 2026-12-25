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
      .pipeThrough(new TextDecoderStream())
      .getReader();
    try {
      let buffer = "";
      while (!signal.aborted) {
        const chunk = await reader.read();
        if (chunk.done) break;
        buffer += chunk.value;
        const events = buffer.split(/\r?\n\r?\n/);
        buffer = events.pop() ?? "";
        for (const event of events) {
          const lines = event.split(/\r?\n/);
          if (
            lines.some(
              (line) =>
                line.startsWith("event:") &&
                line.slice(6).trim() === "auth-expired",
            )
          )
            return "expired";
          const data = lines
            .filter((line) => line.startsWith("data:"))
            .map((line) => line.slice(5))
            .join("\n");
          if (!data) continue;
          if (signal.aborted) break;
          cursor =
            lines
              .find((line) => line.startsWith("id:"))
              ?.slice(3)
              .trim() ?? cursor;
          receive(data, cursor);
        }
      }
    } finally {
      await reader.cancel();
    }
  } catch {
    // The store owns retry timing and ignores aborted subscriptions.
  }
  return "reconnecting";
}
