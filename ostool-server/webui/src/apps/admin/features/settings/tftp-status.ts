import type {
  AdminTftpConfigResponse,
  TftpStatus,
} from "@/types/api.generated";

export function savedMessage({ restart_required }: AdminTftpConfigResponse) {
  return restart_required
    ? "已保存，重启 ostool 服务后生效"
    : "TFTP 配置已保存";
}

export function tftpNotice(
  saved: AdminTftpConfigResponse,
  status?: TftpStatus,
) {
  const { tftp, active_tftp: active, restart_required } = saved;
  const notes: string[] = [];
  if (restart_required) {
    notes.push("已保存，重启 ostool 服务后生效。重启前不能执行 Reconcile。");
    if (active.enabled && !tftp.enabled)
      notes.push(
        status?.healthy
          ? "当前监听仍在运行。"
          : "当前进程仍使用原配置，请核对实际监听状态。",
      );
  }
  if (
    [active, tftp].some(
      (c) =>
        c.provider === "system_tftpd_hpa" &&
        (!c.manage_config || !c.reconcile_on_start || !c.enabled),
    ) ||
    (active.provider === "system_tftpd_hpa" &&
      tftp.provider !== active.provider)
  )
    notes.push(
      "tftpd-hpa 独立运行，请手动核对外部服务配置和旧监听。ostool 不会自动停止外部进程。",
    );
  return notes.join("");
}
