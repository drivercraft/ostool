import { toast } from "sonner";
import { useState } from "react";
import { admin } from "@/api/events";
import { api } from "@/api/resources";
import { Button } from "@/components/ui/button";
import { usePermissions } from "@/components/permissions";
import { useEditableResource } from "../../hooks/use-editable-resource";
import {
  TextField,
  ReloadNotice,
  TextareaField,
  Section,
  Notice,
  ConfirmAction,
} from "@/components/forms";
import type { DeviceConnection as Connection } from "@/types/api";

function connectionSnapshot(source: Connection | null) {
  return {
    revision: source?.revision ?? 0,
    value: { endpoint: source?.endpoint ?? "", ca: source?.ca_pem ?? "" },
  };
}
export function DeviceConnection({
  id,
  source,
}: {
  id: string;
  source: Connection | null;
}) {
  const { local, can } = usePermissions();
  const [token, setToken] = useState("");
  const editable = useEditableResource({
    resourceKey: id,
    source: connectionSnapshot(source),
    refresh: () => admin.refresh(["board_editor"]),
    secretDirty: !!token,
    save: async ({ endpoint, ca }, baseline) =>
      connectionSnapshot(
        await api.saveDeviceConnection(id, {
          endpoint,
          ca_pem: ca || null,
          token: token || undefined,
          expected_revision: baseline.revision || undefined,
        }),
      ),
    onSaved: () => setToken(""),
  });
  const {
    conflict,
    draft: { endpoint, ca },
  } = editable;
  return (
    <Section
      title="设备认证"
      columns={2}
      hint={
        source?.configured
          ? "已配置设备连接。凭据留空保留现有凭据。"
          : local
            ? "可通过设备内网 UDP 发现 axloader，也可直接配置 HTTP 地址。"
            : "设备内网支持 axloader HTTP，无需 HTTPS 证书或设备凭据；也可通过 UDP 发现。"
      }
    >
      {conflict && (
        <ReloadNotice
          onReload={() => {
            setToken("");
            editable.reload();
          }}
          label="载入最新配置"
        >
          服务器认证配置已更新，输入已保留。
        </ReloadNotice>
      )}
      <fieldset
        className="contents"
        disabled={editable.saving || !can("devices.manage")}
      >
        <TextField
          label="设备 HTTP / HTTPS 地址"
          fullWidth={false}
          value={endpoint}
          onValue={(endpoint) =>
            editable.update((old) => ({ ...old, endpoint }))
          }
          hint="例如 http://192.168.10.20:8080，只填写来源地址；HTTP 必须使用内网 IP。"
        />
        <TextField
          label="设备独立凭据"
          fullWidth={false}
          value={token}
          type="password"
          onValue={setToken}
          hint="可选，仅设备支持 Bearer 认证时填写，至少 32 个字符；普通 axloader 留空。"
        />
        <TextareaField
          label="设备 CA 证书（可选）"
          value={ca}
          onValue={(ca) => editable.update((old) => ({ ...old, ca }))}
          hint="设备使用私有 CA 时填写 PEM 证书；留空使用系统信任的 CA。"
        />
        <Button
          permission="devices.manage"
          disabled={editable.saving || conflict || !endpoint}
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
              await api.removeDeviceConnection(id, baseline.revision);
              return connectionSnapshot(null);
            });
            if (!ok) throw new Error("未移除设备认证，请检查当前配置");
          }}
        />
      )}
    </Section>
  );
}
