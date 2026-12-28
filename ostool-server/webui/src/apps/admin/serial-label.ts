import type { SerialPortKey } from "@/types/api.generated";

// Preserve the interface and non-default port on multi-channel USB adapters.
export function compactSerialKey({ kind, value }: SerialPortKey) {
  let name = value;
  if (kind === "usb_id" || kind === "usb_path") {
    name = value.slice(value.lastIndexOf("/") + 1);
    if (kind === "usb_id")
      name = name.replace(/^usb-.*_([^_]+-if\d+(?:-port\d+)?)$/, "$1");
    name = name.replace(/-port0$/, "");
  }
  return name.length > 20 ? "…" + name.slice(-19) : name;
}
