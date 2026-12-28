import { indexSerialPorts } from "./serial-owners";
import { useMemo } from "react";
import { useList, useResource } from "@/api/events";
import { type BoardEditorFormState } from "./board-form";
import type {
  BoardConfigResponse,
  SerialPortSummary,
  SerialPortKeyKind,
  SerialPortKey,
} from "@/types/api.generated";
import type { Dispatch, SetStateAction } from "react";

export function useBoardSerial(
  board: BoardConfigResponse | undefined,
  form: BoardEditorFormState,
  setForm: Dispatch<SetStateAction<BoardEditorFormState>>,
) {
  const boards = useList("boards"),
    serial = useList("serial"),
    virtual = useResource("virtual");
  function chooseSerial(value: string, relay = false) {
    const colon = value.indexOf(":");
    const kind = value.slice(0, colon) as SerialPortKeyKind;
    const key = value.slice(colon + 1);
    setForm((f) =>
      relay
        ? { ...f, relay_serial_key_kind: kind, relay_serial_key_value: key }
        : { ...f, serial_key_kind: kind, serial_key_value: key },
    );
  }
  const { matches: matchingSerialPorts, portOwners } = useMemo(
    () => indexSerialPorts(boards, serial, board?.id),
    [boards, serial, board?.id],
  );
  const serialWarnings = [
    ...(form.boot_kind !== "httpboot" && form.serial_enabled
      ? [
          {
            label: "通信端口",
            key: { kind: form.serial_key_kind, value: form.serial_key_value },
          },
        ]
      : []),
    ...(form.power_management_kind === "zhongsheng_relay"
      ? [
          {
            label: "控制端口",
            key: {
              kind: form.relay_serial_key_kind,
              value: form.relay_serial_key_value,
            },
          },
        ]
      : []),
  ].flatMap(({ label, key }) => {
    const owners = portOwners(key);
    return owners.length
      ? [`${label}已被 ${owners.join("、")} 占用，请更换端口或禁用占用方。`]
      : [];
  });
  if (
    form.serial_enabled &&
    form.boot_kind !== "httpboot" &&
    form.power_management_kind === "zhongsheng_relay" &&
    form.serial_key_value &&
    form.relay_serial_key_value
  ) {
    const communication = {
      kind: form.serial_key_kind,
      value: form.serial_key_value,
    };
    const control = {
      kind: form.relay_serial_key_kind,
      value: form.relay_serial_key_value,
    };
    const controlPaths = new Set(
      matchingSerialPorts(control).map((p) => p.current_device_path),
    );
    if (
      (communication.kind === control.kind &&
        communication.value === control.value) ||
      matchingSerialPorts(communication).some((p) =>
        controlPaths.has(p.current_device_path),
      )
    )
      serialWarnings.push(
        "控制端口已被当前配置的通信端口占用，请选择不同串口。",
      );
  }
  const serialOptions = (relay = false) => {
    const choices = [
      { value: "", label: "请选择稳定设备" },
      ...serial
        .filter((p) => !relay || p.stable_identity)
        .map((p) => ({
          value: `${p.primary_key_kind}:${p.primary_key_value}`,
          label: `${serialLabel(p)}${portOwners({
            kind: p.primary_key_kind!,
            value: p.primary_key_value!,
          })
            .map((id) => ` · 已被 ${id} 占用`)
            .join("")}`,
          disabled: !p.stable_identity,
        })),
      ...(!relay
        ? (virtual?.devices ?? []).map((d) => ({
            value: `qemu:${d.id}`,
            label: `QEMU · ${d.id} · ${d.mac_address}`,
          }))
        : []),
    ];
    const key: SerialPortKey = relay
      ? { kind: form.relay_serial_key_kind, value: form.relay_serial_key_value }
      : { kind: form.serial_key_kind, value: form.serial_key_value };
    const value = `${key.kind}:${key.value}`;
    if (!key.value || choices.some((choice) => choice.value === value))
      return choices;
    const matches = matchingSerialPorts(key);
    if (matches.length > 0) {
      choices.push({
        value,
        label:
          matches.length === 1
            ? serialLabel(matches[0], key)
            : `${value}（匹配多个接口）`,
        disabled: matches.length > 1,
      });
    }
    return choices;
  };
  return { matchingSerialPorts, serialOptions, chooseSerial, serialWarnings };
}
function serialLabel(p: SerialPortSummary, key?: SerialPortKey) {
  const keyKind = key?.kind ?? p.primary_key_kind;
  const kind =
    keyKind === "serial_number"
      ? "SN"
      : keyKind === "usb_id"
        ? "USB ID"
        : "USB PATH";
  return `${kind} ${key?.value ?? p.primary_key_value ?? "无稳定标识"} · ${p.current_device_path} · ${p.manufacturer ?? ""} ${p.product ?? ""}`;
}
export function serialDetails(
  matchingSerialPorts: (key: SerialPortKey) => SerialPortSummary[],
  portKey: SerialPortKey,
): string | undefined {
  if (!portKey.value) return undefined;
  const matches = matchingSerialPorts(portKey);
  if (matches.length > 1)
    return "匹配多个串口接口，请选择 USB ID 或 USB PATH。";
  const port = matches[0];
  return port
    ? `${port.usb_id ?? port.usb_path ?? ""} · ${port.current_device_path} · ${port.manufacturer ?? ""} ${port.product ?? ""} · VID:PID ${port.usb_vendor_id?.toString(16) ?? "—"}:${port.usb_product_id?.toString(16) ?? "—"}`
    : "当前未检测到该设备，保留稳定标识";
}
