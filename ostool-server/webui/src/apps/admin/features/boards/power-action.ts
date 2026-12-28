// A power request needs a unique idempotency key, including on LAN HTTP
// origins where randomUUID is unavailable.
export function newPowerRequestId() {
  if (crypto.randomUUID) return crypto.randomUUID();
  return Array.from(crypto.getRandomValues(new Uint8Array(16)), (byte) =>
    byte.toString(16).padStart(2, "0"),
  ).join("");
}

export function readPowerActionId(key: string) {
  try {
    return sessionStorage.getItem(key) ?? "";
  } catch {
    return "";
  }
}

export function savePowerActionId(key: string, id: string | null) {
  try {
    if (id === null) sessionStorage.removeItem(key);
    else sessionStorage.setItem(key, id);
  } catch {
    // Storage only restores status after reload. The current tab tracks it in memory.
  }
}
