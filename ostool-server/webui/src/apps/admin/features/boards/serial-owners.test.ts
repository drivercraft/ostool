import { expect, it } from "vitest";
import type {
  AdminBoardSummary,
  SerialPortKey,
  SerialPortSummary,
} from "@/types/api.generated";
import { indexSerialPorts } from "./serial-owners";

const ports = [0, 1].map((n) => ({
  current_device_path: `tty${n}`,
  usb_id: `id${n}`,
  usb_path: `path${n}`,
  serial_number: "shared",
})) as SerialPortSummary[];
const usb: SerialPortKey = { kind: "usb_id", value: "id0" };

function board(id: string, key = usb): AdminBoardSummary {
  return {
    id,
    revision: 1,
    allow_instant_use: false,
    created_at: null,
    updated_at: null,
    dtb_disabled: null,
    incarnation: "incarnation",
    board_type: "demo",
    tags: [],
    disabled: false,
    serial: { key, baud_rate: 115200 },
    power_management: { kind: "manual" },
    network_identity: null,
    boot: { kind: "uboot" },
  };
}

it("finds communication and relay aliases in board order without duplicates", () => {
  const relay = board("relay", { kind: "usb_path", value: "path1" });
  relay.power_management = {
    kind: "zhongsheng_relay",
    control: { mode: "switch" },
    key: { kind: "usb_path", value: "other" },
    resolved_device_path: "tty0",
  };
  const { matches, portOwners } = indexSerialPorts(
    [relay, board("console")],
    ports,
  );
  const shared: SerialPortKey = { kind: "serial_number", value: "shared" };
  expect(matches(shared)).toEqual(ports);
  expect(portOwners(shared)).toEqual(["relay", "console"]);
  expect(portOwners({ kind: "usb_path", value: "path0" })).toEqual([
    "relay",
    "console",
  ]);
  expect(portOwners({ kind: "usb_id", value: "id1" })).toEqual(["relay"]);
});

it("ignores disabled, edited and HTTPboot communication ports but keeps relays", () => {
  const http = board("http");
  http.boot.kind = "httpboot";
  http.power_management = {
    kind: "zhongsheng_relay",
    control: { mode: "switch" },
    key: { kind: "usb_id", value: "id1" },
    resolved_device_path: null,
  };
  const { portOwners } = indexSerialPorts(
    [board("self"), { ...board("off"), disabled: true }, http],
    ports,
    "self",
  );
  expect(portOwners(usb)).toEqual([]);
  expect(portOwners({ kind: "usb_path", value: "path1" })).toEqual(["http"]);
});

it("requires an exact configured key for offline and virtual devices", () => {
  const vm: SerialPortKey = { kind: "qemu", value: usb.value };
  const { portOwners } = indexSerialPorts(
    [board("offline"), board("vm", vm)],
    [],
  );
  expect(portOwners(usb)).toEqual(["offline"]);
  expect(portOwners(vm)).toEqual(["vm"]);
  expect(portOwners({ kind: "usb_path", value: usb.value })).toEqual([]);
});
