import { toast } from "sonner";
import { tftpNotice, savedMessage } from "./tftp-status";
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
} from "@/types/api.generated";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import {
  Section,
  Notice,
  TextField,
  ReloadNotice,
  SelectField,
  CheckField,
  ReadonlyInfo,
  useAction,
} from "@/components/forms";
import { useAdminEdit } from "../../hooks/use-admin-edit";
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
    ...useAdminEdit("tftp"),
    source: { revision: source.revision, value: source },
    refresh: () => admin.refresh(["tftp"]),
    save: async ({ tftp }, baseline) => {
      const r = await api.updateTftpConfig({
        tftp,
        expected_revision: baseline.revision,
      });
      return { revision: r.revision, value: r };
    },
    onSaved: ({ value }) => toast.success(savedMessage(value)),
  });
  const {
    draft: { tftp: config },
    saved,
    conflict,
  } = editable;
  const notice = tftpNotice(saved, status);
  const setConfig = (tftp: TftpConfig) =>
    editable.update((old) => ({ ...old, tftp }));
  const patch = (key: string, value: unknown) =>
    editable.update((old) => ({ ...old, tftp: { ...old.tftp, [key]: value } }));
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
              disabled={
                reconcile.pending || editable.saving || saved.restart_required
              }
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
      {notice && <Notice>{notice}</Notice>}
      <Section title="本进程配置与已保存配置">
        <ReadonlyInfo
          entries={{
            本进程采用: describeConfig(saved.active_tftp),
            已保存: describeConfig(saved.tftp),
          }}
        />
      </Section>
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
          <Section title="编辑下次启动配置">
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
                  hint="保存不会写入系统文件。开启托管后，启动时自动协调或手动执行 Reconcile 可覆盖配置并重启 tftpd-hpa。默认部署请保持关闭。"
                  checked={config.manage_config}
                  onChange={(v) => patch("manage_config", v)}
                />
                <CheckField
                  label="启动时自动协调托管服务"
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

function describeConfig(c: TftpConfig) {
  const params =
    c.provider === "builtin"
      ? c.bind_addr
      : [
          c.address,
          c.config_path,
          c.service_name,
          c.username,
          c.options,
          c.manage_config ? "自动托管" : "手动维护",
          c.manage_config && c.reconcile_on_start ? "启动时协调" : "",
        ]
          .filter(Boolean)
          .join(" · ");
  return [c.provider, c.enabled ? "启用" : "禁用", c.root_dir, params].join(
    " · ",
  );
}
