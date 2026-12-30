import { useSearchParams } from "react-router-dom";

export function queryFilter(
  query: URLSearchParams,
  key: string,
  allowed: readonly string[],
): string {
  const value = query.get(key) ?? "";
  return allowed.includes(value) ? value : "";
}

export function updateListQuery(
  query: URLSearchParams,
  changes: Record<string, string>,
): URLSearchParams {
  const next = new URLSearchParams(query);
  for (const [key, value] of Object.entries(changes)) {
    if (value) next.set(key, value);
    else next.delete(key);
  }
  return next;
}

/** Keep URL-backed filters current on links, refreshes and history navigation. */
export function useListQuery() {
  const [query, setQuery] = useSearchParams();
  return [
    query,
    (changes: Record<string, string>) =>
      setQuery((current) => updateListQuery(current, changes), {
        replace: true,
      }),
  ] as const;
}
