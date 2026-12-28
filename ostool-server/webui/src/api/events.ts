import { useQuery, replaceEqualDeep } from "@tanstack/react-query";
import { useEffect, useSyncExternalStore, useMemo, useState } from "react";
import { authEvent, sessionSignalKey, authSurface } from "@/auth-session";
import { accounts } from "./resources/accounts";
import type { AuthUser } from "@/types/api.generated";
import type { Resources } from "./contracts";
import { AdminStore } from "./store";
export { AdminStore } from "./store";
export type { Connection, Envelope, Resources } from "./contracts";

type ArrayResourceKey = {
  [K in keyof Resources]: Resources[K] extends readonly unknown[] ? K : never;
}[keyof Resources];

export const admin = new AdminStore("site");
export const account = new AdminStore("site");
export const pageEvents = () => (authSurface() === "admin" ? admin : account);
export function useIdentity(enabled: boolean) {
  const store = pageEvents();
  const surface = authSurface();
  const [generation, setGeneration] = useState(0);
  useEffect(() => {
    if (!enabled) return;
    const changed = (event: Event) => {
      if (
        event instanceof StorageEvent &&
        event.key !== null &&
        event.key !== sessionSignalKey(surface)
      )
        return;
      store.setScope("site");
      store.client.removeQueries({ queryKey: [surface, "identity"] });
      setGeneration((n) => n + 1);
    };
    window.addEventListener(authEvent(surface), changed);
    window.addEventListener("storage", changed);
    return () => {
      window.removeEventListener(authEvent(surface), changed);
      window.removeEventListener("storage", changed);
    };
  }, [enabled, store, surface]);
  return useQuery({
    queryKey: [surface, "identity", generation],
    enabled,
    queryFn: ({ signal }) => accounts.me(signal),
    retry: false,
    gcTime: 0,
  });
}
export function accessKey(user?: AuthUser) {
  return (
    user &&
    [
      user.id,
      user.role_id,
      user.is_admin,
      user.can_access_admin,
      ...user.permissions.slice().sort(),
    ].join(":")
  );
}

export function useAccountResource<K extends keyof Resources>(topic: K) {
  return useSyncExternalStore(account.subscribe, () => account.get(topic));
}
export function useAccountConnection() {
  return useSyncExternalStore(account.subscribe, account.getConnection);
}
export function useStoreErrors(store: AdminStore) {
  const get = useMemo(() => {
    let last: Record<string, string> = {};
    return () => (last = replaceEqualDeep(last, store.getErrors()));
  }, [store]);
  return useSyncExternalStore(store.subscribe, get);
}

export function useAccountErrors() {
  return useStoreErrors(account);
}
export function useResource<K extends keyof Resources>(topic: K) {
  return useSyncExternalStore(admin.subscribe, () => admin.get(topic));
}
export function useList<K extends ArrayResourceKey>(topic: K): Resources[K] {
  return useResource(topic) ?? [];
}
export function useConnection() {
  return useSyncExternalStore(admin.subscribe, admin.getConnection);
}
export function useErrors() {
  return useStoreErrors(admin);
}

export function useSecurityResource<K extends "security" | "security_sessions">(
  topic: K,
) {
  const store = pageEvents();
  return useSyncExternalStore(store.subscribe, () => store.get(topic));
}
export function useSecurityError() {
  const store = pageEvents();
  return useSyncExternalStore(
    store.subscribe,
    () => store.getErrors().security ?? store.getErrors().security_sessions,
  );
}

export function useSiteResource() {
  const store = pageEvents();
  return useSyncExternalStore(store.subscribe, () => store.get("site"));
}
export function usePublicDevices() {
  useEffect(() => account.watchPublic("device_catalog"), []);
  return useAccountResource("device_catalog");
}
export function useDeviceDocuments() {
  useEffect(() => account.watchPublic("device_documents"), []);
  return useAccountResource("device_documents");
}
export function useDeviceDocument() {
  const view = useAccountResource("device_document");
  return view && "id" in view ? view : undefined;
}
