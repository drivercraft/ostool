import { authSurface } from "@/auth-session";
import {
  type Connection,
  type Envelope,
  type PowerResult,
  type Resources,
  type Runtime,
} from "./contracts";
import { AdminStore } from "./store";
export { AdminStore } from "./store";
export type {
  Connection,
  Envelope,
  PowerResult,
  Resources,
  Runtime,
} from "./contracts";
import { useEffect, useSyncExternalStore } from "react";

type ArrayResourceKey = {
  [K in keyof Resources]: Resources[K] extends readonly unknown[] ? K : never;
}[keyof Resources];

export const admin = new AdminStore("site");
export const account = new AdminStore("site");
export const pageEvents = () => (authSurface() === "admin" ? admin : account);
export function useAccountResource<K extends keyof Resources>(topic: K) {
  return useSyncExternalStore(account.subscribe, () => account.get(topic));
}
export function useAccountConnection() {
  return useSyncExternalStore(account.subscribe, account.getConnection);
}
export function useAccountErrors() {
  return useSyncExternalStore(account.subscribe, account.getErrors);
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
  return useSyncExternalStore(admin.subscribe, admin.getErrors);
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
  return useAccountResource("device_document");
}
