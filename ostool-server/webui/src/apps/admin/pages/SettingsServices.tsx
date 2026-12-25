import { MessageToast } from "@/components/message-toast";
import { usePermissions } from "@/components/permissions";
import { PagePanel, EditorFooter } from "@/components/page-panel";
import { ListToolbar } from "@/components/list-toolbar";
import { useId, useState } from "react";
import { api } from "@/api/client";
import { useResource, useList } from "@/api/events";
import type {
  AdminServerConfigResponse,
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
  Notice,
  ReadonlyInfo,
  useAction,
} from "@/components/forms";
import { useEditableResource } from "../hooks/use-editable-resource";

export function TftpState({ status }: { status: TftpStatus }) {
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
export function Tftp() {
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
  source: TftpConfig;
  status?: TftpStatus;
}) {
  const { can, local } = usePermissions();
  const formId = useId();
  const [config, setConfig] = useState(source);
  const task = useAction(),
    reconcile = useAction();
  const live = JSON.stringify(source);
  const editable = useEditableResource({
    source: live,
    draft: JSON.stringify(config),
    resourceKey: "tftp",
  });
  const { conflict } = editable;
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
            disabled={task.pending}
            onClick={() => {
              setConfig(source);
              editable.setBaseline(live);
              editable.setPreviousSource(null);
            }}
          >
            取消
          </Button>
          <Button
            permission="server.manage"
            type="submit"
            form={formId}
            disabled={task.pending || conflict}
          >
            {task.pending ? "保存中…" : "保存配置"}
          </Button>
        </EditorFooter>
      }
    >
      <form
        id={formId}
        onSubmit={(e) => {
          e.preventDefault();
          if (!conflict)
            void task.run(async () => {
              const r = await api.updateTftpConfig(config);
              editable.setPreviousSource(live);
              setConfig(r.tftp);
              editable.setBaseline(JSON.stringify(r.tftp));
            }, "TFTP 配置已保存");
        }}
      >
        {conflict && (
          <ReloadNotice
            onReload={() => {
              setConfig(source);
              editable.setBaseline(JSON.stringify(source));
            }}
          >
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
export function Server() {
  const source = useResource("server");
  return (
    <>
      {source ? (
        <ServerForm source={source} />
      ) : (
        <Skeleton className="h-40 w-full" />
      )}
    </>
  );
}
function ServerForm({ source }: { source: AdminServerConfigResponse }) {
  const { can, local } = usePermissions();
  const permission = can("runtime.manage") ? "runtime.manage" : "server.manage";
  const formId = useId();
  const [config, setConfig] = useState(source.editable);
  const networks = useList("network");
  const task = useAction();
  const live = JSON.stringify(source.editable);
  const editable = useEditableResource({
    source: live,
    draft: JSON.stringify(config),
    resourceKey: "server",
  });
  const { conflict } = editable;
  return (
    <PagePanel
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
            disabled={task.pending}
            onClick={() => {
              setConfig(source.editable);
              editable.setBaseline(live);
              editable.setPreviousSource(null);
            }}
          >
            取消
          </Button>
          <Button
            permission={permission}
            type="submit"
            form={formId}
            disabled={task.pending || conflict}
          >
            {task.pending ? "保存中…" : "保存配置"}
          </Button>
        </EditorFooter>
      }
    >
      <form
        id={formId}
        onSubmit={(e) => {
          e.preventDefault();
          if (can(permission) && !conflict)
            void task.run(async () => {
              if (
                Object.values(config.upload_limits).some(
                  (value) => !Number.isInteger(value) || value < 1,
                )
              )
                throw new Error("上传限制必须填写大于零的整数");
              const r = await api.updateServerConfig(config);
              editable.setPreviousSource(live);
              setConfig(r.editable);
              editable.setBaseline(JSON.stringify(r.editable));
            }, "Server 配置已保存");
        }}
      >
        {conflict && (
          <ReloadNotice
            onReload={() => {
              setConfig(source.editable);
              editable.setBaseline(JSON.stringify(source.editable));
            }}
          >
            服务器配置发生变化，草稿已保留。
          </ReloadNotice>
        )}
        <fieldset disabled={!can(permission)}>
          {config.audit_retention_days != null && (
            <Section title="审计日志保留">
              <TextField
                label="保留天数"
                type="number"
                min={0}
                max={3650}
                step={1}
                required
                value={config.audit_retention_days}
                disabled={!can("audits.manage")}
                hint="0 表示永久保留；1–3650 天。每小时清理任务会读取最新策略。"
                onValue={(value) =>
                  setConfig((current) => ({
                    ...current,
                    audit_retention_days: Number(value),
                  }))
                }
              />
            </Section>
          )}
          <Section title="网络与上传">
            <SelectField
              label="网络接口"
              value={config.network.interface}
              onValue={(v) =>
                setConfig((c) => ({ ...c, network: { interface: v } }))
              }
              options={[
                { value: "", label: "请选择网络接口" },
                ...networks.map((n) => ({ value: n.name, label: n.label })),
              ]}
            />
            <TextField
              label="Session 文件上传上限（MiB）"
              type="number"
              min={1}
              step={1}
              value={config.upload_limits.session_file_max_mib}
              onValue={(v) =>
                setConfig((c) => ({
                  ...c,
                  upload_limits: {
                    ...c.upload_limits,
                    session_file_max_mib: Number(v),
                  },
                }))
              }
            />
            {(
              [
                [
                  "session_total_max_mib",
                  "会话文件总容量（MiB）",
                  "全部文件合计容量，不小于单文件上限",
                ],
                [
                  "session_max_files",
                  "会话最多文件数",
                  "同名覆盖不增加文件数量",
                ],
                [
                  "storage_max_mib",
                  "全部会话存储上限（MiB）",
                  "限制所有会话文件的总容量",
                ],
                [
                  "user_total_max_mib",
                  "账号文件总容量（MiB）",
                  "限制同一账号全部活动会话的文件总量",
                ],
                [
                  "user_max_concurrent_uploads",
                  "单账号上传并发数",
                  "1–32；同一会话同时只允许一个上传",
                ],
                [
                  "max_concurrent_uploads",
                  "全局上传并发数",
                  "1–32；每个会话同时仅允许一个上传",
                ],
                [
                  "upload_timeout_secs",
                  "上传总时限（秒）",
                  "15–3600；连续 15 秒无数据也会终止",
                ],
              ] as const
            )
              .filter(([key]) => !local || !key.startsWith("user_"))
              .map(([key, label, placeholder]) => (
                <TextField
                  key={key}
                  label={label}
                  type="number"
                  min={1}
                  step={1}
                  hint={placeholder}
                  value={config.upload_limits[key]}
                  onValue={(v) =>
                    setConfig((c) => ({
                      ...c,
                      upload_limits: { ...c.upload_limits, [key]: Number(v) },
                    }))
                  }
                />
              ))}
          </Section>
        </fieldset>
      </form>
    </PagePanel>
  );
}

// 可编辑业务策略与部署密钥分开；页面始终通过 SSE 接收保存结果。
type PolicyField = {
  key: keyof import("@/types/api").AccountSettings;
  label: string;
  hint: string;
  type?: "check" | "number" | "select" | "list";
  min?: number;
  max?: number;
  placeholder?: string;
  options?: { value: string; label: string }[];
  fullWidth?: boolean;
};
