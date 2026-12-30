import { admin, useList } from "@/api/events";
import { type BoardEditorFormState } from "./board-form";
import {
  Section,
  TextField,
  TextareaField,
  SelectField,
} from "@/components/forms";
import { MacPicker } from "@/apps/admin/components/mac-picker";
import type { BoardFields } from "./use-board-editor";

export function DeviceBinding({
  form,
  set,
  setForm,
  board,
}: Pick<BoardFields, "form" | "set" | "setForm" | "board">) {
  const loaders = useList("loaders"),
    requiresConnection = admin.capabilities.http_boot_requires_connection;
  const selectedLoader = loaders.find(
    (d) => d.mac_address === form.network_mac.trim().toLowerCase(),
  );

  return (
    <Section
      title="启动与绑定"
      columns={3}
      hint="选择启动方式后，下方对应配置可编辑；其他配置保留草稿。"
    >
      <SelectField
        label="启动方式"
        hint={
          requiresConnection
            ? "新增公网 HTTPboot 开发板会先禁用保存。保存后配置设备认证，再取消禁用并保存以开放分配。"
            : "启动方式决定下方配置是否可编辑。"
        }
        value={form.boot_kind}
        onValue={(v) =>
          setForm((f) => ({
            ...f,
            boot_kind: v as BoardEditorFormState["boot_kind"],
            disabled:
              !board && requiresConnection && v === "httpboot"
                ? true
                : f.disabled,
          }))
        }
        options={[
          { value: "uboot", label: "U-Boot" },
          { value: "pxe", label: "PXE" },
          { value: "httpboot", label: "axloader (HTTP Boot)" },
        ]}
      />
      <MacPicker
        value={form.network_mac}
        onChange={(value) => set("network_mac", value)}
        devices={loaders}
        boardId={board?.id}
        disabled={form.boot_kind === "uboot"}
      />
      <TextField
        label="设备架构"
        readOnly
        value={
          selectedLoader?.online
            ? selectedLoader.arch
            : selectedLoader
              ? "未知（设备离线）"
              : "未知（未发现设备）"
        }
        hint={
          selectedLoader
            ? `${selectedLoader.ip_address} · ${selectedLoader.hardware.product} · ${selectedLoader.conflict ? "MAC 冲突" : selectedLoader.bound_board_id ? `已绑定 ${selectedLoader.bound_board_id}` : selectedLoader.online ? "在线，未绑定" : "离线，未绑定"}`
            : undefined
        }
      />
      <TextareaField
        label="PXE 备注"
        value={form.pxe_notes}
        disabled={form.boot_kind !== "pxe"}
        onValue={(v) => set("pxe_notes", v)}
      />
    </Section>
  );
}
