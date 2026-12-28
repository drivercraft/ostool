import { usePermissions } from "@/components/permissions";
import { PagePanel, EditorFooter } from "@/components/page-panel";
import { useId } from "react";
import { api } from "@/api/resources";
import { admin, useResource, useList } from "@/api/events";
import type { AdminServerConfigResponse } from "@/types/api.generated";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import {
  Section,
  TextField,
  ReloadNotice,
  SelectField,
} from "@/components/forms";
import { useAdminEdit } from "../../hooks/use-admin-edit";
import { useEditableResource } from "../../hooks/use-editable-resource";

export default function Server() {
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
  const networks = useList("network");
  const editable = useEditableResource({
    ...useAdminEdit("server", "", "Server 配置已保存"),
    source: { revision: source.revision, value: source.editable },
    refresh: () => admin.refresh(["server"]),
    save: async (config, baseline) => {
      if (
        Object.values(config.upload_limits).some(
          (value) => !Number.isInteger(value) || value < 1,
        )
      )
        throw new Error("上传限制必须填写大于零的整数");
      const r = await api.updateServerConfig({
        ...config,
        expected_revision: baseline.revision,
      });
      return { revision: r.revision, value: r.editable };
    },
  });
  const { draft: config, conflict } = editable;
  const setConfig = (change: (current: typeof config) => typeof config) =>
    editable.form.setValues(change, { shouldDirty: true });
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
            disabled={editable.saving}
            onClick={editable.reload}
          >
            取消
          </Button>
          <Button
            permission={permission}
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
          if (can(permission) && !conflict) void editable.submit();
        }}
      >
        {conflict && (
          <ReloadNotice onReload={editable.reload}>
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
