import { MessageToast } from "@/components/message-toast";
import { usePermissions } from "@/components/permissions";
import { PagePanel, EditorFooter } from "@/components/page-panel";
import { ListToolbar } from "@/components/list-toolbar";
import { useId } from "react";
import { api } from "@/api/resources";
import { admin, useResource } from "@/api/events";
import type {
  AdminTftpConfigResponse,
  TftpConfig,
  TftpStatus,
  SystemTftpdHpaConfig,
} from "@/types/api";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import {
  Section,
  TextField,
  ReloadNotice,
  SelectField,
  CheckField,
  ReadonlyInfo,
  useAction,
} from "@/components/forms";
import { useEditableResource } from "../../hooks/use-editable-resource";

export default function Tftp() {
  const source = useResource("tftp");
  const status = useResource("tftp_status");
  return source ? (
    <TftpForm source={source} status={status} />
  ) : (
    <Skeleton className="h-40 w-full" />
  );
}
function TftpForm({
  source,
  status,
}: {
  source: AdminTftpConfigResponse;
  status?: TftpStatus;
}) {
  const { can, local } = usePermissions();
  const formId = useId();
  const reconcile = useAction();
  const editable = useEditableResource({
    resourceKey: "tftp",
    source: { revision: source.revision, value: source.tftp },
    refresh: () => admin.refresh(["tftp"]),
    message: "TFTP 配置已保存",
    save: async (tftp, baseline) => {
      const r = await api.updateTftpConfig({
        tftp,
        expected_revision: baseline.revision,
      });
      return { revision: r.revision, value: r.tftp };
    },
  });
  const { draft: config, update: setConfig, conflict } = editable;
  const patch = (key: string, value: unknown) =>
    setConfig((c) => ({ ...c, [key]: value }));
  function provider(provider: TftpConfig["provider"]) {
    if (provider === config.provider) return;
    setConfig(
      provider === "builtin"
        ? {
            provider,
            enabled: config.enabled,
            root_dir: config.root_dir,
            bind_addr: "0.0.0.0:69",
          }
        : {
            provider,
            enabled: config.enabled,
            root_dir: config.root_dir,
            config_path: "/etc/default/tftpd-hpa",
            service_name: "tftpd-hpa",
            username: "tftp",
            address: ":69",
            options: "-l -s --map-file /etc/ostool-server-tftp.rules",
            manage_config: false,
            reconcile_on_start: false,
          },
    );
  }
  return (
    <PagePanel
      toolbar={
        <ListToolbar
          actions={
            <Button
              permission="server.manage"
              type="button"
              variant="outline"
              disabled={reconcile.pending}
              onClick={() =>
                void reconcile.run(
                  () => api.reconcileTftp(),
                  "Reconcile 已执行",
                )
              }
            >
              {reconcile.pending ? "执行中…" : "执行 Reconcile"}
            </Button>
          }
        />
      }
      footer={
        <EditorFooter
          status={
            conflict
              ? "服务器配置已更新，草稿已保留"
              : editable.dirty
                ? "存在未保存的修改"
                : ""
          }
        >
          <Button
            type="button"
            variant="outline"
            disabled={editable.saving}
            onClick={editable.reset}
          >
            取消
          </Button>
          <Button
            permission="server.manage"
            type="submit"
            form={formId}
            disabled={editable.saving || conflict}
          >
            {editable.saving ? "保存中…" : "保存配置"}
          </Button>
        </EditorFooter>
      }
    >
      <form
        id={formId}
        onSubmit={(e) => {
          e.preventDefault();
          if (can("server.manage") && !conflict) void editable.submit();
        }}
      >
        {conflict && (
          <ReloadNotice onReload={editable.reload}>
            服务器配置发生变化，草稿已保留。
          </ReloadNotice>
        )}
        <fieldset disabled={!can("server.manage")}>
          <Section title="服务配置">
            <SelectField
              label="Provider"
              value={config.provider}
              onValue={(v) => provider(v as TftpConfig["provider"])}
              options={[
                { value: "builtin", label: "内建 TFTP" },
                { value: "system_tftpd_hpa", label: "system_tftpd_hpa" },
              ]}
            />
            <CheckField
              label="启用 TFTP"
              hint={
                local
                  ? "允许设备下载会话文件；网络写入仍被拒绝。"
                  : "在设备内网提供只读下载；公网版必须绑定明确的设备内网 IP，不能使用 0.0.0.0。"
              }
              checked={config.enabled}
              onChange={(v) => patch("enabled", v)}
            />
            <TextField
              label="根目录"
              hint="服务需要在此目录下写入上传和会话文件。systemd 部署使用自定义目录时，请先配置 ReadWritePaths 并授予 ostool 写权限。"
              value={config.root_dir}
              onValue={(v) => patch("root_dir", v)}
              required
            />
            {config.provider === "builtin" ? (
              <TextField
                label="绑定地址"
                value={config.bind_addr}
                onValue={(v) => patch("bind_addr", v)}
                required
              />
            ) : (
              <>
                {(
                  [
                    ["config_path", "配置文件"],
                    ["service_name", "服务名"],
                    ["username", "运行用户"],
                    ["address", "监听地址"],
                    ["options", "启动选项"],
                  ] as const
                ).map(([key, label]) => (
                  <TextField
                    key={key}
                    label={label}
                    value={(config as SystemTftpdHpaConfig)[key] ?? ""}
                    onValue={(v) => patch(key, v)}
                  />
                ))}
                <CheckField
                  label="允许服务端写入配置并重启服务"
                  hint="开启后，保存或执行 Reconcile 会覆盖配置文件并重启 TFTP 服务。默认 systemd 部署没有这些权限，请保持关闭并手动管理 tftpd-hpa。"
                  checked={config.manage_config}
                  onChange={(v) => patch("manage_config", v)}
                />
                <CheckField
                  label="启动时自动 reconcile"
                  checked={config.reconcile_on_start}
                  onChange={(v) => patch("reconcile_on_start", v)}
                />
              </>
            )}
          </Section>
        </fieldset>
      </form>
      {status && (
        <section className="page-section">
          <h2>运行状态</h2>
          <TftpState status={status} />
        </section>
      )}
    </PagePanel>
  );
}
function TftpState({ status }: { status: TftpStatus }) {
  return (
    <>
      <ReadonlyInfo
        entries={{
          Provider: status.provider,
          启用: status.enabled,
          健康: status.healthy,
          目录可写: status.writable,
          根目录: status.root_dir,
          监听地址: status.bind_addr_or_address,
          服务状态: status.service_state,
          "服务器 IP": status.resolved_server_ip,
          子网掩码: status.resolved_netmask,
        }}
      />
      {status.last_error && <MessageToast message={status.last_error} />}
    </>
  );
}
