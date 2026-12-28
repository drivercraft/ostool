import { pageEvents } from "./events";
import { request, writeDtb, type RequestOptions } from "./transport/http";
import type { InvalidationTopic } from "./topics";
import type { DtbFileResponse } from "@/types/api.generated";

type Write = RequestOptions & {
  method: "DELETE" | "POST" | "PUT" | "PATCH";
  invalidates: readonly InvalidationTopic[];
  // When the server publishes this exact change, refresh locally only if
  // the subscription was unavailable or replaced during the write.
  fromEvents?: boolean;
  deleteConnectionFor?: string;
};

export function mutateDtbFile(path: string, options: Write) {
  return mutate<DtbFileResponse>(path, options, writeDtb);
}

// Keep credentials out of mutation variables, keys and cached results.
export async function mutate<T>(
  path: string,
  { invalidates, fromEvents, deleteConnectionFor: id, ...options }: Write,
  send: (path: string, options: RequestOptions) => Promise<T> = request,
): Promise<T> {
  const store = pageEvents();
  const current = store.mutationScope();
  const subscription = fromEvents && store.subscription;
  const deleting = () => id !== undefined && store.editingBoard(id);
  let result: T;
  const mutation = store.client.getMutationCache().build(store.client, {
    mutationFn: async () => {
      if (deleting()) await store.cancel("board_editor");
      if (!current()) throw new DOMException("登录状态已变化", "AbortError");
      result = await send(path, options);
    },
    onSuccess: async () => {
      if (!current() || options.signal?.aborted) return;
      if (deleting()) await store.cancel("board_editor");
      if (!current() || (subscription && store.subscription === subscription))
        return;
      if (id && deleting()) store.confirmDelete(id);
      store.refresh(
        id && !deleting()
          ? invalidates.filter((topic) => topic !== "board_editor")
          : invalidates,
      );
    },
  });
  try {
    await mutation.execute(undefined);
    return result!;
  } finally {
    store.client.getMutationCache().remove(mutation);
  }
}
