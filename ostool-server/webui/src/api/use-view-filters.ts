import { useEffect, useRef } from "react";
import type { AdminStore } from "./store";
import type { View } from "./queries";

export function useViewFilters<
  K extends "listing" | "audit" | "lease" | "editor",
>(store: AdminStore, key: K, filters: View[K], invalid = false) {
  const identity = filters ? queryKey(filters) : "";
  const search = filters?.q;
  const previous = useRef(search);
  useEffect(() => {
    if (invalid) return;
    const delayed = previous.current !== search;
    previous.current = search;
    if (!delayed) {
      store.setFilters(key, filters);
      return;
    }
    const timer = setTimeout(() => store.setFilters(key, filters), 300);
    return () => clearTimeout(timer);
  }, [store, key, identity, invalid]);
  useEffect(() => () => store.setFilters(key, null), [store, key]);
  return identity;
}

export const queryKey = (query: object) =>
  JSON.stringify(
    Object.entries(query)
      .filter(([, v]) => v !== undefined && v !== null && v !== "")
      .map(([k, v]) => [
        k,
        k === "from" || k === "to" ? Date.parse(String(v)) : v,
      ])
      .sort(([a], [b]) => String(a).localeCompare(String(b))),
  );
