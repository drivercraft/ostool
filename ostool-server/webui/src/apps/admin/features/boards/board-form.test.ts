import { describe, expect, it } from "vitest";
import {
  boardEditorId,
  defaultFormState,
  boardToFormState,
  buildRequestPayload,
  validateForm,
  buildPowerManagementConfig,
  type BoardEditorFormState,
} from "./board-form";
import type { BoardConfigResponse } from "@/types/api.generated";
describe("board configuration contracts", () => {
  it("loads a board only when editing or copying it", () => {
    expect(boardEditorId("/boards", "?copy=old")).toBeNull();
    expect(boardEditorId("/boards/new", "")).toBeNull();
    expect(boardEditorId("/boards/%XX", "")).toBeNull();
    expect(boardEditorId("/boards/new", "?copy=rack%201")).toBe("rack 1");
    expect(boardEditorId("/boards/rack%202", "?copy=old")).toBe("rack 2");
  });

  it("defaults old relay configurations to switch and serializes only switch fields", () => {
    const form = boardToFormState({
      ...buildRequestPayload(defaultFormState()),
      id: "old-relay",
      power_management: {
        kind: "zhongsheng_relay",
        key: { kind: "serial_number", value: "relay" },
      },
    } as BoardConfigResponse);
    expect(form.relay_control_mode).toBe("switch");
    expect(form.power_on_press_ms).toBe(200);
    expect(form.power_off_press_ms).toBe(200);
    expect(buildPowerManagementConfig(form)).toEqual({
      kind: "zhongsheng_relay",
      key: { kind: "serial_number", value: "relay" },
      control: { mode: "switch" },
    });
  });
  it("preserves button durations when editing and excludes them after switching mode", () => {
    const power = {
      kind: "zhongsheng_relay" as const,
      key: { kind: "serial_number" as const, value: "relay" },
      control: {
        mode: "power_button" as const,
        power_on_press_ms: 150,
        power_off_press_ms: 350,
      },
    };
    const form = boardToFormState({
      ...buildRequestPayload(defaultFormState()),
      id: "button",
      power_management: power,
    } as BoardConfigResponse);
    expect(buildRequestPayload(form).power_management).toEqual(power);
    form.relay_control_mode = "switch";
    expect(buildPowerManagementConfig(form)).toEqual({
      ...power,
      control: { mode: "switch" },
    });
    form.relay_control_mode = "power_button";
    expect(buildPowerManagementConfig(form)).toEqual(power);
  });
  it.each([49, 1001, 50.5, NaN, Infinity])(
    "rejects invalid button duration %s for both actions",
    (duration) => {
      const form: BoardEditorFormState = {
        ...defaultFormState(),
        board_type: "arm",
        disabled: true,
        power_management_kind: "zhongsheng_relay" as const,
        relay_serial_key_value: "relay",
        relay_control_mode: "power_button" as const,
      };
      form.power_on_press_ms = duration;
      expect(validateForm(form)).toContain("开机按压时长");
      form.power_on_press_ms = 50;
      form.power_off_press_ms = duration;
      expect(validateForm(form)).toContain("关机按压时长");
      form.relay_control_mode = "switch";
      expect(validateForm(form)).toBe("");
    },
  );
  it.each([50, 200, 1000])("accepts button duration %s", (duration) => {
    const form: BoardEditorFormState = {
      ...defaultFormState(),
      board_type: "arm",
      disabled: true,
      power_management_kind: "zhongsheng_relay" as const,
      relay_serial_key_value: "relay",
      relay_control_mode: "power_button" as const,
      power_on_press_ms: duration,
      power_off_press_ms: duration,
    };
    expect(validateForm(form)).toBe("");
  });
  it.each(["new", "New", "NEW", ".", "..", " new "])(
    "rejects reserved board ID %s",
    (id) => {
      const f = {
        ...defaultFormState(),
        id,
        board_type: "arm",
        disabled: true,
        power_on_cmd: "on",
        power_off_cmd: "off",
      };
      expect(validateForm(f)).toContain("保留值");
    },
  );
  it("requires a console for enabled U-Boot boards but permits disabled drafts", () => {
    const f = {
      ...defaultFormState(),
      board_type: "arm",
      power_on_cmd: "on",
      power_off_cmd: "off",
    };
    expect(validateForm(f)).toContain("必须配置串口");
    f.disabled = true;
    expect(validateForm(f)).toBe("");
    f.disabled = false;
    f.serial_enabled = true;
    f.serial_key_value = "console";
    expect(validateForm(f)).toBe("");
  });
  it("serializes only the current HTTPboot profile shape", () => {
    const current = {
      revision: 1,
      incarnation: "incarnation",
      id: "current",
      allow_instant_use: false,
      board_type: "firmware-board",
      tags: [],
      notes: null,
      disabled: false,
      serial: null,
      power_management: {
        kind: "custom" as const,
        power_on_cmd: "true",
        power_off_cmd: "true",
      },
      network_identity: { mac_address: "02:00:00:00:00:21" },
      boot: {
        kind: "httpboot" as const,
        serial_parameters: null,
        dtb_name: "board.dtb",
      },
    };
    const form = boardToFormState(current);
    expect(validateForm(form)).toBe("");
    expect(buildRequestPayload(form).boot).toEqual({
      kind: "httpboot",
      dtb_name: "board.dtb",
      serial_parameters: null,
    });
  });
  it("hides manual serial in axloader payload and restores the U-Boot draft", () => {
    const f = defaultFormState();
    f.serial_enabled = true;
    f.serial_key_value = "manual";
    f.serial_baud_rate = 921600;
    f.boot_kind = "httpboot";
    expect(buildRequestPayload(f).serial).toBeNull();
    f.boot_kind = "uboot";
    expect(buildRequestPayload(f).serial).toEqual({
      key: { kind: "serial_number", value: "manual" },
      baud_rate: 921600,
    });
  });
  it("allows power configuration before board identity and HTTPboot MAC exist", () => {
    const f = defaultFormState();
    f.power_on_cmd = "on";
    f.power_off_cmd = "off";
    f.boot_kind = "httpboot";
    expect(buildPowerManagementConfig(f)).toEqual({
      kind: "custom",
      power_on_cmd: "on",
      power_off_cmd: "off",
    });
    expect(validateForm(f)).toContain("MAC");
  });
  it("round trips all existing U-Boot and power fields", () => {
    const b: BoardConfigResponse = {
      revision: 1,
      incarnation: "incarnation",
      reset_command: "restore-board --baseline",
      id: "a",
      board_type: "arm",
      tags: ["x", "y"],
      allow_instant_use: false,
      disabled: true,
      notes: "note",
      serial: { key: { kind: "usb_path", value: "stable" }, baud_rate: 921600 },
      power_management: {
        kind: "zhongsheng_relay",
        control: { mode: "switch" },
        key: { kind: "serial_number", value: "relay" },
      },
      network_identity: { mac_address: "02:00:00:00:00:01" },
      boot: {
        kind: "uboot",
        use_tftp: true,
        dtb_name: "one.dtb",
        kernel_load_addr: "0x1",
        fit_load_addr: "0x2",
        bootm_addr: "0x3",
        network_mode: "static_ip",
        board_ip: "10.0.0.2",
        server_ip: "10.0.0.1",
        netmask: "255.255.255.0",
        gatewayip: "10.0.0.1",
      },
    };
    const { revision: _revision, incarnation: _incarnation, ...request } = b;
    expect(buildRequestPayload(boardToFormState(b))).toEqual({
      ...request,
      power_management: { ...b.power_management, control: { mode: "switch" } },
      reset_command: b.reset_command,
      allow_instant_use: false,
      network_identity: null,
    });
  });
  it("preserves PXE notes and manually entered MAC", () => {
    const f = defaultFormState();
    f.board_type = "arm";
    f.power_on_cmd = "on";
    f.power_off_cmd = "off";
    f.boot_kind = "pxe";
    f.pxe_notes = "PXE notes";
    f.network_mac = "02:00:00:00:00:22";
    expect(buildRequestPayload(f).boot).toEqual({
      kind: "pxe",
      notes: "PXE notes",
    });
    expect(buildRequestPayload(f).network_identity?.mac_address).toBe(
      f.network_mac,
    );
  });
  it("derives QEMU serial from power configuration and still requires MAC", () => {
    const f = defaultFormState();
    f.power_management_kind = "qemu";
    f.virtual_device_id = "one";
    f.serial_enabled = true;
    f.serial_key_kind = "qemu";
    f.serial_key_value = "other";
    f.boot_kind = "httpboot";
    expect(buildRequestPayload(f).serial).toBeNull();
    expect(validateForm(f)).not.toContain("串口");
    expect(validateForm(f)).toContain("MAC");
  });

  it("persists optional axloader serial overrides without touching the U-Boot serial draft", () => {
    const f = defaultFormState();
    f.board_type = "uefi-http";
    f.boot_kind = "httpboot";
    f.network_mac = "02:00:00:00:00:31";
    f.axloader_serial_parameters_enabled = true;
    f.axloader_baud_rate = 921600;
    f.axloader_data_bits = 7;
    f.axloader_parity = "even";
    f.axloader_stop_bits = "two";
    f.axloader_flow_control = "rts_cts";

    expect(buildRequestPayload(f).boot).toEqual({
      kind: "httpboot",
      serial_parameters: {
        baud_rate: 921600,
        data_bits: 7,
        parity: "even",
        stop_bits: "two",
        flow_control: "rts_cts",
      },
    });
    f.axloader_serial_parameters_enabled = false;
    expect(buildRequestPayload(f).boot).toEqual({
      kind: "httpboot",
      serial_parameters: null,
    });
    f.boot_kind = "uboot";
    f.serial_enabled = true;
    f.serial_key_value = "manual";
    expect(buildRequestPayload(f).serial?.key.value).toBe("manual");
  });
});
