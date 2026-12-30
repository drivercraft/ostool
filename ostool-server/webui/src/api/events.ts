import { useQuery, replaceEqualDeep, skipToken } from "@tanstack/react-query";
import {
  useEffect,
  useSyncExternalStore,
  useMemo,
  useState,
  useLayoutEffect,
  useRef,
} from "react";
import { authEvent, sessionSignalKey, authSurface } from "@/auth-session";
import { accounts } from "./resources/accounts";
import type { AuthUser } from "@/types/api.generated";
import { securityOptions, type Snapshot } from "./queries";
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
export function useVerificationStatus() {
  const store = pageEvents();
  const { data: snapshot, error } = useQuery(securityOptions(store.prefix));
  const data = snapshot as Snapshot | undefined;
  return {
    status: data?.security,
    error: data?.issues?.security ?? error?.message,
  };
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

// Keep the last successful selection subscribed while a new filter loads.
// Only its key is retained. Errors must not unmount a rental draft, but a
// denial (an issues-only snapshot) must immediately clear the old selection.
export function useFilteredResource<
  K extends "rental_editor" | "listing" | "audit" | "session_history",
>(store: AdminStore, topic: K) {
  const option = useSyncExternalStore(store.subscribe, () =>
    store.option(topic),
  );
  const ready = useSyncExternalStore(
    store.subscribe,
    () => !!option && store.client.getQueryData(option.queryKey) !== undefined,
  );
  const previous = useRef<typeof option>(undefined);
  const prior = previous.current;
  const keep =
    option &&
    !ready &&
    prior &&
    option.queryKey.slice(0, 4).every((v, i) => v === prior.queryKey[i]);
  const selected = keep ? prior : option;
  useLayoutEffect(() => {
    if (!option || ready) previous.current = option;
  }, [option, ready]);
  const { data } = useQuery(
    {
      ...(selected ?? { queryKey: ["inactive", topic], queryFn: skipToken }),
      enabled: false,
      gcTime: 0,
      select: (value: unknown) => (value as Snapshot)[topic],
    },
    store.client,
  );
  return data;
}
