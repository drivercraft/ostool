import type {
  AdminBoardSummary,
  SerialPortKey,
  SerialPortSummary,
} from "@/types/api.generated";

export function indexSerialPorts(
  boards: AdminBoardSummary[],
  ports: SerialPortSummary[],
  editingId?: string,
) {
  const aliases = new Map<string, SerialPortSummary[]>();
  function addAlias(alias: string, port: SerialPortSummary) {
    const entries = aliases.get(alias);
    if (entries) entries.push(port);
    else aliases.set(alias, [port]);
  }
  for (const port of ports) {
    if (port.serial_number) addAlias(`sn:${port.serial_number}`, port);
    for (const value of new Set([port.usb_id, port.usb_path]))
      if (value) addAlias(`usb:${value}`, port);
  }
  function matches({ kind, value }: SerialPortKey) {
    if (!value || kind === "qemu") return [];
    return (
      aliases.get(`${kind === "serial_number" ? "sn" : "usb"}:${value}`) ?? []
    );
  }

  // Keep exact keys for offline devices and paths for cross-role USB aliases.
  const owners = new Map<string, Set<number>>();
  function* identities(key: SerialPortKey) {
    yield `${key.kind}:${key.value}`;
    for (const port of matches(key)) yield `path:${port.current_device_path}`;
  }
  boards.forEach((board, index) => {
    if (board.disabled || board.id === editingId) return;
    function claim(port: {
      key: SerialPortKey;
      resolved_device_path?: string | null;
    }) {
      const keys = [...identities(port.key)];
      if (port.resolved_device_path)
        keys.push(`path:${port.resolved_device_path}`);
      for (const key of keys) {
        if (!owners.has(key)) owners.set(key, new Set());
        owners.get(key)!.add(index);
      }
    }
    if (board.boot.kind !== "httpboot" && board.serial) claim(board.serial);
    if (board.power_management.kind === "zhongsheng_relay")
      claim(board.power_management);
  });

  function portOwners(key: SerialPortKey) {
    if (!key.value) return [];
    const indices = new Set<number>();
    for (const id of identities(key))
      for (const i of owners.get(id) ?? []) indices.add(i);
    return [...indices].sort((a, b) => a - b).map((i) => boards[i].id);
  }
  return { matches, portOwners };
}
