import { useList, useResource } from "@/api/events";
import { type BoardEditorFormState } from "./board-form";
import {
  Section,
  FieldTitle,
  TextField,
  SelectField,
  CheckField,
} from "@/components/forms";
import {
  SerialRuntimeDetails,
  serialRuntimeLabel,
} from "@/apps/admin/components/serial-runtime";
import { serialDetails } from "./use-board-serial";
import type { BoardFields } from "./use-board-editor";

export function SerialSettings({
  form,
  set,
  matchingSerialPorts,
  serialOptions,
  chooseSerial,
  board,
}: Pick<
  BoardFields,
  | "form"
  | "set"
  | "matchingSerialPorts"
  | "serialOptions"
  | "chooseSerial"
  | "board"
>) {
  const sessions = useList("sessions"),
    serialManager = useResource("serial_manager");
  return (
    <div className="board-editor-columns">
      <Section
        title="手动串口"
        columns={3}
        hint="用于 U-Boot 与 PXE；axloader HTTP Boot 使用下方自动串口。"
      >
        <CheckField
          label="启用串口"
          disabled={form.boot_kind === "httpboot"}
          checked={form.serial_enabled}
          onChange={(v) => set("serial_enabled", v)}
          hint="启用 U-Boot 开发板必须配置串口；未完成配置可先禁用保存。"
        />
        <SelectField
          label="稳定串口"
          disabled={form.boot_kind === "httpboot" || !form.serial_enabled}
          hint={serialDetails(matchingSerialPorts, {
            kind: form.serial_key_kind,
            value: form.serial_key_value,
          })}
          value={
            form.serial_key_value
              ? `${form.serial_key_kind}:${form.serial_key_value}`
              : ""
          }
          onValue={(v) => chooseSerial(v)}
          options={serialOptions()}
        />
        <TextField
          label="波特率"
          disabled={form.boot_kind === "httpboot" || !form.serial_enabled}
          type="number"
          min={1}
          value={form.serial_baud_rate}
          onValue={(v) => set("serial_baud_rate", Number(v))}
        />
      </Section>
      <Section
        title="自动串口"
        columns={3}
        hint="仅用于 axloader HTTP Boot；未指定参数时采用设备上报值。"
      >
        <CheckField
          label="指定串口参数"
          disabled={form.boot_kind !== "httpboot"}
          checked={form.axloader_serial_parameters_enabled}
          onChange={(v) => set("axloader_serial_parameters_enabled", v)}
        />
        <div data-slot="field">
          <FieldTitle
            label="串口状态"
            hint={
              <SerialRuntimeDetails
                status={
                  sessions.find((session) => session.board_id === board?.id)
                    ?.serial_runtime
                }
              />
            }
          />
          <div className="board-readonly-value">
            {serialRuntimeLabel(
              sessions.find((session) => session.board_id === board?.id)
                ?.serial_runtime,
            )}
          </div>
        </div>
        <div data-slot="field">
          <FieldTitle label="自动发现" />
          <div className="board-readonly-value">
            发现请求 {serialManager?.pending ?? 0} · 候选监听{" "}
            {serialManager?.candidates ?? 0}
          </div>
        </div>
        <TextField
          disabled={
            form.boot_kind !== "httpboot" ||
            !form.axloader_serial_parameters_enabled
          }
          label="axloader 波特率"
          type="number"
          min={1}
          value={form.axloader_baud_rate}
          onValue={(v) => set("axloader_baud_rate", Number(v))}
          hint="整组参数优先于 axloader 上报；未配置时采用上报值或 115200/8N1"
        />
        <SelectField
          disabled={
            form.boot_kind !== "httpboot" ||
            !form.axloader_serial_parameters_enabled
          }
          label="数据位"
          value={String(form.axloader_data_bits)}
          onValue={(v) => set("axloader_data_bits", Number(v))}
          options={[
            { value: "7", label: "7" },
            { value: "8", label: "8" },
          ]}
        />
        <SelectField
          disabled={
            form.boot_kind !== "httpboot" ||
            !form.axloader_serial_parameters_enabled
          }
          label="校验"
          value={form.axloader_parity}
          onValue={(v) =>
            set("axloader_parity", v as BoardEditorFormState["axloader_parity"])
          }
          options={[
            { value: "none", label: "无" },
            { value: "odd", label: "奇校验" },
            { value: "even", label: "偶校验" },
          ]}
        />
        <SelectField
          disabled={
            form.boot_kind !== "httpboot" ||
            !form.axloader_serial_parameters_enabled
          }
          label="停止位"
          value={form.axloader_stop_bits}
          onValue={(v) =>
            set(
              "axloader_stop_bits",
              v as BoardEditorFormState["axloader_stop_bits"],
            )
          }
          options={[
            { value: "one", label: "1" },
            { value: "two", label: "2" },
          ]}
        />
        <SelectField
          disabled={
            form.boot_kind !== "httpboot" ||
            !form.axloader_serial_parameters_enabled
          }
          label="流控"
          value={form.axloader_flow_control}
          onValue={(v) =>
            set(
              "axloader_flow_control",
              v as BoardEditorFormState["axloader_flow_control"],
            )
          }
          options={[
            { value: "none", label: "无" },
            { value: "rts_cts", label: "RTS/CTS" },
          ]}
        />
      </Section>
    </div>
  );
}
