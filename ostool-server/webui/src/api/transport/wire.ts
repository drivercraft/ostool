import type { Envelope } from "../contracts";

export function revision(value: number) {
  if (!Number.isSafeInteger(value) || value < 0)
    throw new RangeError("版本号超过浏览器可精确处理的范围");
  return value;
}

export function checkRevision(key: string, value: unknown) {
  if (value != null && (key === "revision" || key === "expected_revision"))
    revision(value as number);
  return value;
}

export function parseWireJson(text: string): unknown {
  return JSON.parse(text, checkRevision);
}

export function decodeEnvelope(text: string): Envelope {
  const value = parseWireJson(text) as Envelope;
  if (
    !value ||
    (value.kind !== "snapshot" && value.kind !== "update") ||
    typeof value.epoch !== "string" ||
    !value.epoch ||
    !Number.isSafeInteger(value.revision) ||
    !value.data ||
    typeof value.data !== "object" ||
    Array.isArray(value.data) ||
    (value.invalidated !== undefined &&
      (!Array.isArray(value.invalidated) ||
        !value.invalidated.every((key) => typeof key === "string")))
  )
    throw new Error("无效的事件格式");
  return value;
}
