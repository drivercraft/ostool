import { Controller } from "react-hook-form";
import { admin } from "@/api/events";
import {
  Section,
  TextField,
  FormGrid,
  TextareaField,
  CheckField,
} from "@/components/forms";
import type { BoardFields } from "./use-board-editor";

export function BasicSettings({
  form,
  set,
  saving,
  editable,
}: Pick<BoardFields, "form" | "set" | "editable"> & { saving: boolean }) {
  return (
    <Section title="基本信息" columns={3}>
      <TextField
        label="板型"
        required
        value={form.board_type}
        onValue={(v) => set("board_type", v)}
        hint="用于资源分配的板型标签"
      />
      <Controller
        control={editable.form.control}
        name="id"
        render={({ field, fieldState }) => (
          <TextField
            label="ID"
            disabled={saving}
            value={field.value}
            onValue={field.onChange}
            aria-invalid={fieldState.invalid}
            status={fieldState.error?.message}
            hint="留空自动生成"
          />
        )}
      />
      <FormGrid columns={2} className="board-metadata-fields">
        <TextareaField
          fullWidth={false}
          label="标签"
          value={form.tags_text}
          onValue={(v) => set("tags_text", v)}
          hint="用逗号或换行分隔"
        />
        <TextareaField
          fullWidth={false}
          label="备注"
          value={form.notes}
          onValue={(v) => set("notes", v)}
        />
      </FormGrid>
      {admin.capabilities.rentals && (
        <CheckField
          label="允许自动审批"
          checked={form.allow_instant_use}
          onChange={(value) => set("allow_instant_use", value)}
          hint="拥有免审批权限的用户提交符合角色限制的申请后自动通过；其他申请仍需管理员审核，已有预约时段不可重叠。"
        />
      )}
      <CheckField
        label="禁用开发板"
        checked={form.disabled}
        onChange={(v) => set("disabled", v)}
      />
    </Section>
  );
}
