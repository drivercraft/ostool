import type { Runtime } from "@/api/events";
import type { AdminBoardSummary } from "@/types/api";

export const boardLabels = {
  unknown: "状态未知",
  shared: "共享资源占用",
  pending: "会话记录待同步",
  idle: "空闲",
  using: "使用中",
  releasing: "释放中",
  error: "恢复或释放失败",
  disabled: "已禁用",
  dtb_disabled: "DTB 已禁用",
  dtb_unknown: "DTB 状态未知",
};

export function boardStatus(
  board: Pick<AdminBoardSummary, "disabled" | "dtb_disabled">,
  runtime?: Runtime,
): keyof typeof boardLabels {
  if (board.disabled) return "disabled";
  if (!runtime) return "unknown";
  if (runtime.lease_state === "using" && runtime.shared_resource_busy)
    return "shared";
  if (runtime.lease_state !== "idle") return runtime.lease_state;
  if (runtime.persistence_pending) return "pending";
  if (board.dtb_disabled === null) return "dtb_unknown";
  return board.dtb_disabled ? "dtb_disabled" : "idle";
}

export function canDeleteBoard(runtime: Runtime | undefined, force: boolean) {
  return !!runtime && (force || runtime.lease_state === "idle");
}
