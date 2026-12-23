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
  receive: (data: string) => void,
  disconnected: (expired: boolean) => void,
) {
  let cursor = "";
  while (!signal.aborted) {
    try {
      const headers = studioHeaders();
      if (cursor) headers.set("last-event-id", cursor);
      const response = await fetch(url, { headers, signal });
      if (response.status === 401 || response.status === 403) {
        disconnected(true);
        return;
      }
      if (!response.ok || !response.body) throw new Error("无法订阅服务事件");
      const reader = response.body
        .pipeThrough(new TextDecoderStream())
        .getReader();
      let buffer = "";
      while (!signal.aborted) {
        const chunk = await reader.read();
        if (chunk.done) break;
        buffer += chunk.value;
        const events = buffer.split(/\r?\n\r?\n/);
        buffer = events.pop() ?? "";
        for (const event of events) {
          const lines = event.split(/\r?\n/);
          const data = lines
            .filter((line) => line.startsWith("data:"))
            .map((line) => line.slice(5))
            .join("\n");
          if (!data) continue;
          receive(data);
          cursor =
            lines
              .find((line) => line.startsWith("id:"))
              ?.slice(3)
              .trim() ?? "";
        }
      }
    } catch {
      if (signal.aborted) return;
    }
    if (signal.aborted) return;
    disconnected(false);
    await new Promise((resolve) => setTimeout(resolve, 1500));
  }
}
