import type { PowerResult } from "@/types/api.generated";
import { MessageToast } from "@/components/message-toast";
import { useEffect, useState } from "react";
import { api } from "@/api/resources";
import { useList, useResource } from "@/api/events";
import {
  buildPowerManagementConfig,
  type BoardEditorFormState,
} from "./board-form";
import type { BoardConfigResponse } from "@/types/api.generated";
import { Button } from "@/components/ui/button";
import {
  Section,
  TextField,
  FormGrid,
  SelectField,
  Notice,
  useAction,
} from "@/components/forms";
import {
  newPowerRequestId,
  readPowerActionId,
  savePowerActionId,
} from "./power-action";
import { usePermissions } from "@/components/permissions";
import { serialDetails } from "./use-board-serial";
import type { BoardFields } from "./use-board-editor";

export function PowerSettings({
  board,
  form,
  set,
  boardActions,
  matchingSerialPorts,
  serialOptions,
  chooseSerial,
}: Pick<
  BoardFields,
  | "board"
  | "form"
  | "set"
  | "boardActions"
  | "matchingSerialPorts"
  | "serialOptions"
  | "chooseSerial"
>) {
  const virtual = useResource("virtual");
  const { result, activeAction, disabled, sendPower } = useBoardPower(
    board,
    form,
    boardActions,
  );
  return (
    <>
      <Section
        title="电源管理"
        columns={3}
        hint="选择模块后可直接测试开关机，无需先保存开发板。"
      >
        <SelectField
          label="电源模块"
          value={form.power_management_kind}
          onValue={(v) =>
            set(
              "power_management_kind",
              v as BoardEditorFormState["power_management_kind"],
            )
          }
          options={[
            { value: "manual", label: "手动供电" },
            { value: "custom", label: "Custom 命令" },
            { value: "zhongsheng_relay", label: "中盛继电器" },
            { value: "qemu", label: "QEMU 虚拟设备" },
          ]}
        />
        <SelectField
          disabled={form.power_management_kind !== "qemu"}
          label="虚拟设备"
          value={form.virtual_device_id}
          onValue={(v) => set("virtual_device_id", v)}
          options={[
            { value: "", label: "选择已有虚拟设备" },
            ...(virtual?.devices ?? []).map((d) => ({
              value: d.id,
              label: `${d.id} · ${d.mac_address}`,
            })),
          ]}
        />
        <SelectField
          disabled={form.power_management_kind !== "zhongsheng_relay"}
          label="继电器"
          hint={serialDetails(matchingSerialPorts, {
            kind: form.relay_serial_key_kind,
            value: form.relay_serial_key_value,
          })}
          value={
            form.relay_serial_key_value
              ? `${form.relay_serial_key_kind}:${form.relay_serial_key_value}`
              : ""
          }
          onValue={(v) => chooseSerial(v, true)}
          options={serialOptions(true)}
        />
        {form.power_management_kind === "zhongsheng_relay" && (
          <>
            <SelectField
              label="继电器控制模式"
              value={form.relay_control_mode}
              onValue={(v) =>
                set(
                  "relay_control_mode",
                  v as BoardEditorFormState["relay_control_mode"],
                )
              }
              options={[
                { value: "switch", label: "电源通断（switch）" },
                { value: "power_button", label: "电源按键（power_button）" },
              ]}
            />
            {form.relay_control_mode === "power_button" && (
              <>
                <TextField
                  label="开机按压时长（ms）"
                  type="number"
                  min={50}
                  max={1000}
                  step={1}
                  value={form.power_on_press_ms}
                  onValue={(v) => set("power_on_press_ms", Number(v))}
                />
                <TextField
                  label="关机按压时长（ms）"
                  type="number"
                  min={50}
                  max={1000}
                  step={1}
                  value={form.power_off_press_ms}
                  onValue={(v) => set("power_off_press_ms", Number(v))}
                />
                <Notice>
                  按键无真实电源反馈，实际电源状态未知（unknown）；未知状态下开机短按也可能关机。200
                  ms 仅在当前 SE3588 Linux 验证。Type-C
                  接入时关机可能自动再开；纯电池测试在 40
                  秒观察内保持关机。Linux 需设置 HandlePowerKey=poweroff 并退出
                  evtest --grab；U-Boot 或自研 OS 未处理按键时不承诺正常关机。
                </Notice>
              </>
            )}
          </>
        )}
        {form.power_management_kind === "custom" && (
          <TextField
            label="电源资源标识"
            value={form.resource_id}
            onValue={(value) => set("resource_id", value)}
            hint="共用电源通道的开发板应使用相同标识。未填写时按同一通道处理。"
          />
        )}
        <FormGrid columns={2}>
          <div
            className="board-inline-field"
            data-slot="field"
            role="group"
            aria-label="上电测试"
          >
            <TextField
              label="上电命令"
              disabled={form.power_management_kind !== "custom"}
              value={form.power_on_cmd}
              onValue={(value) => set("power_on_cmd", value)}
            />
            <Button
              permission="devices.power"
              type="button"
              variant="outline"
              disabled={disabled}
              onClick={() => void sendPower("on")}
            >
              {activeAction === "on"
                ? "测试中…"
                : form.power_management_kind === "zhongsheng_relay" &&
                    form.relay_control_mode === "power_button"
                  ? "开机按键测试"
                  : "上电测试"}
            </Button>
          </div>
          <div
            className="board-inline-field"
            data-slot="field"
            role="group"
            aria-label="下电测试"
          >
            <TextField
              label="下电命令"
              disabled={form.power_management_kind !== "custom"}
              value={form.power_off_cmd}
              onValue={(value) => set("power_off_cmd", value)}
            />
            <Button
              permission="devices.power"
              type="button"
              variant="outline"
              disabled={disabled}
              onClick={() => void sendPower("off")}
            >
              {activeAction === "off"
                ? "测试中…"
                : form.power_management_kind === "zhongsheng_relay" &&
                    form.relay_control_mode === "power_button"
                  ? "关机按键测试"
                  : "下电测试"}
            </Button>
          </div>
        </FormGrid>
      </Section>
      <MessageToast
        kind={result?.state === "failed" ? "error" : "success"}
        message={
          result?.state === "succeeded"
            ? (result.message ??
              `${result.action === "on" ? "上电" : "下电"}命令已完成`)
            : result?.state === "failed"
              ? `电源命令失败：${result.message}`
              : null
        }
      />
    </>
  );
}
function useBoardPower(
  board: BoardConfigResponse | undefined,
  form: BoardEditorFormState,
  boardActions: BoardFields["boardActions"],
) {
  const { can } = usePermissions();
  const power = useAction(),
    actions = useList("power_actions");
  const storageKey = `ostool-power:${board?.id ?? "new"}`;
  const [actionId, setActionId] = useState(() => readPowerActionId(storageKey));
  const [accepted, setAccepted] = useState<PowerResult>();
  const result = actions.find((a) => a.id === actionId) ?? accepted;
  const [requestedAction, setRequestedAction] = useState<"on" | "off">();
  const powerBusy = power.pending || result?.state === "running";
  const activeAction = power.pending
    ? requestedAction
    : result?.state === "running"
      ? result.action
      : undefined;
  const disabled =
    powerBusy ||
    form.power_management_kind === "manual" ||
    (boardActions ? !boardActions.power.allowed : !can("devices.power"));
  async function sendPower(action: "on" | "off") {
    if (disabled) return;
    await power.run(async () => {
      const id = newPowerRequestId();
      setActionId(id);
      savePowerActionId(storageKey, id);
      setAccepted(undefined);
      setRequestedAction(action);
      const value = await api.powerAction({
        request_id: id,
        action,
        power_management: buildPowerManagementConfig(form),
      });
      setAccepted(value);
    }, false);
  }
  useEffect(() => {
    if (result && result.state !== "running")
      savePowerActionId(storageKey, null);
  }, [result, storageKey]);
  return { result, activeAction, disabled, sendPower };
}
