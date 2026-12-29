import { toast } from "sonner";
import { useLayoutEffect } from "react";
import { useController, useForm } from "react-hook-form";
import { admin, useErrors } from "@/api/events";
import { api } from "@/api/resources";
import { Button } from "@/components/ui/button";
import { usePermissions } from "@/components/permissions";
import { useAdminEdit } from "../../hooks/use-admin-edit";
import { useEditableResource } from "../../hooks/use-editable-resource";
import {
  TextField,
  ReloadNotice,
  TextareaField,
  Section,
  Notice,
  ConfirmAction,
} from "@/components/forms";
import type { DeviceConnection as Connection } from "@/types/api.generated";

function connectionSnapshot(source: Connection) {
  return {
    revision: source.revision,
    incarnation: source.incarnation,
    value: { endpoint: source.endpoint ?? "", ca: source.ca_pem ?? "" },
  };
}
export function DeviceConnection({
  id,
  source,
  sourceReplaced,
  confirmingDelete,
}: {
  id: string;
  source: Connection;
  sourceReplaced?: boolean;
  confirmingDelete?: boolean;
}) {
  const { local, can } = usePermissions();
  const credential = useForm({ defaultValues: { token: "" } });
  const { field: token } = useController({
    name: "token",
    control: credential.control,
  });
  const error = useErrors().board_editor;
  const editable = useEditableResource({
    ...useAdminEdit("board_editor", "connection:" + id),
    source: connectionSnapshot(source),
    allowRemoval: true,
    sourceReplaced,
    refresh: () => admin.refresh(["board_editor"]),
    secretDirty: credential.formState.isDirty,
    save: async ({ endpoint, ca }, baseline) =>
      connectionSnapshot(
        await api.saveDeviceConnection(id, {
          endpoint,
          ca_pem: ca || null,
          token: token.value || undefined,
          expected_revision: baseline.revision || undefined,
          expected_incarnation: baseline.incarnation!,
        }),
      ),
    onSaved: () => credential.reset(),
  });
  const { field: endpoint } = useController({
    name: "endpoint",
    control: editable.form.control,
  });
  const { field: ca } = useController({
    name: "ca",
    control: editable.form.control,
  });
  const pending = confirmingDelete && !editable.replaced;
  const conflict = editable.conflict || pending;
  useLayoutEffect(() => {
    if (editable.replaced || editable.denied) credential.reset();
  }, [editable.replaced, editable.denied]);
  return (
    <Section
      title="设备认证"
      columns={2}
      hint={
        editable.saved.endpoint
          ? "已配置设备连接。凭据留空保留现有凭据。"
          : local
            ? "可通过设备内网 UDP 发现 axloader，也可直接配置 HTTP 地址。"
            : "设备内网支持 axloader HTTP，无需 HTTPS 证书或设备凭据；也可通过 UDP 发现。"
      }
    >
      {pending &&
        (error ? (
          <ReloadNotice
            label="重试读取"
            onReload={() => admin.refresh(["board_editor"])}
          >
            已删除，状态待确认
          </ReloadNotice>
        ) : (
          <Notice>正在确认删除结果…</Notice>
        ))}
      {editable.conflict && (
        <ReloadNotice
          onReload={() => {
            credential.reset();
            editable.reload();
          }}
          label={editable.replaced ? "打开新设备" : "载入最新配置"}
        >
          {editable.replaced
            ? "原设备已被替换。凭据已清除，打开新设备将放弃旧草稿。"
            : "服务器认证配置已更新，输入已保留。"}
        </ReloadNotice>
      )}
      <fieldset
        className="contents"
        disabled={
          editable.saving ||
          pending ||
          editable.replaced ||
          !can("devices.manage")
        }
      >
        <TextField
          label="设备 HTTP / HTTPS 地址"
          fullWidth={false}
          value={endpoint.value}
          onValue={endpoint.onChange}
          hint="例如 http://192.168.10.20:8080，只填写来源地址；HTTP 必须使用内网 IP。"
        />
        <TextField
          label="设备独立凭据"
          fullWidth={false}
          value={token.value}
          type="password"
          onValue={token.onChange}
          hint="可选，仅设备支持 Bearer 认证时填写，至少 32 个字符；普通 axloader 留空。"
        />
        <TextareaField
          label="设备 CA 证书（可选）"
          value={ca.value}
          onValue={ca.onChange}
          hint="设备使用私有 CA 时填写 PEM 证书；留空使用系统信任的 CA。"
        />
        <Button
          permission="devices.manage"
          disabled={editable.saving || conflict || !endpoint.value}
          onClick={() =>
            void editable.submit().then((ok) => {
              if (ok) toast.success("设备认证配置已保存");
            })
          }
        >
          保存设备认证
        </Button>
      </fieldset>
      {editable.revision > 0 && (
        <ConfirmAction
          permission="devices.manage"
          label="移除设备认证"
          description="移除后该设备不能执行网络启动或升级。请先结束活动会话；公网版还需先禁用开发板。"
          disabled={editable.saving || conflict}
          action={async () => {
            const ok = await editable.submit(async (_, baseline) => {
              await api.removeDeviceConnection(
                id,
                baseline.revision,
                baseline.incarnation!,
              );
              return {
                kind: "deleted",
                value: { endpoint: "", ca: "" },
              };
            });
            if (!ok) throw new Error("未移除设备认证，请检查当前配置");
          }}
        />
      )}
    </Section>
  );
}
