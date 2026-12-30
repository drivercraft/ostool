import { useList, useResource } from "@/api/events";
import { type BoardEditorFormState } from "./board-form";
import {
  Section,
  TextField,
  SelectField,
  CheckField,
} from "@/components/forms";
import { DtbUpload } from "../../pages/Dtbs";
import type { BoardFields } from "./use-board-editor";

export function BootSettings({
  form,
  set,
  setForm,
}: Pick<BoardFields, "form" | "set" | "setForm">) {
  const dtbs = useList("dtbs"),
    tftp = useResource("tftp_status");
  const text = (
    key: keyof BoardEditorFormState,
    label: string,
    props: { hint?: string; fullWidth?: boolean; disabled?: boolean } = {},
  ) => (
    <TextField
      key={key}
      label={label}
      value={String(form[key])}
      onValue={(v) => setForm((f) => ({ ...f, [key]: v }))}
      {...props}
    />
  );

  return (
    <div className="board-editor-columns">
      <div>
        <Section
          title="设备树与 U-Boot 启动"
          columns={3}
          hint="HTTP Boot 可选预设 DTB，先于内核下发。其余配置仅用于 U-Boot。"
        >
          <div className="board-inline-field" data-slot="field">
            <SelectField
              label="预设 DTB"
              disabled={form.boot_kind === "pxe"}
              value={form.dtb_name}
              onValue={(v) => set("dtb_name", v)}
              options={[
                { value: "", label: "无预设" },
                ...dtbs.map((d) => ({
                  value: d.name,
                  label: d.disabled ? `${d.name}（已禁用）` : d.name,
                  disabled: d.disabled,
                })),
              ]}
            />
            <DtbUpload
              disabled={form.boot_kind === "pxe"}
              onUploaded={(name) => set("dtb_name", name)}
            />
          </div>
          {text("kernel_load_addr", "Kernel 加载地址", {
            disabled: form.boot_kind !== "uboot",
          })}
          {text("fit_load_addr", "FIT 加载地址", {
            disabled: form.boot_kind !== "uboot",
          })}
          {text("bootm_addr", "bootm 地址", {
            disabled: form.boot_kind !== "uboot",
          })}
          <CheckField
            label="启用 TFTP"
            disabled={form.boot_kind !== "uboot"}
            checked={form.use_tftp}
            onChange={(v) => set("use_tftp", v)}
          />
        </Section>
      </div>
      <div>
        <Section
          title="TFTP 网络"
          columns={3}
          hint="启用 U-Boot TFTP 后可编辑；静态网络参数仅在静态 IP 模式下生效。"
        >
          <SelectField
            label="网络模式"
            disabled={form.boot_kind !== "uboot" || !form.use_tftp}
            value={form.network_mode}
            onValue={(v) => set("network_mode", v as "dhcp" | "static_ip")}
            options={[
              { value: "dhcp", label: "DHCP" },
              { value: "static_ip", label: "静态 IP" },
            ]}
          />
          {text("board_ip", "开发板 IP", {
            disabled:
              form.boot_kind !== "uboot" ||
              !form.use_tftp ||
              form.network_mode !== "static_ip",
          })}
          {text("server_ip", "服务器 IP", {
            disabled:
              form.boot_kind !== "uboot" ||
              !form.use_tftp ||
              form.network_mode !== "static_ip",
            hint: `默认 ${tftp?.resolved_server_ip ?? "未解析"}`,
          })}
          {text("netmask", "子网掩码", {
            disabled:
              form.boot_kind !== "uboot" ||
              !form.use_tftp ||
              form.network_mode !== "static_ip",
            hint: `默认 ${tftp?.resolved_netmask ?? "未解析"}`,
          })}
          {text("gatewayip", "网关", {
            disabled:
              form.boot_kind !== "uboot" ||
              !form.use_tftp ||
              form.network_mode !== "static_ip",
          })}
        </Section>
      </div>
    </div>
  );
}
