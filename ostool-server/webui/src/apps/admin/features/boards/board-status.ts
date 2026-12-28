import type { Runtime } from "@/types/api.generated";
import type { AdminBoardSummary } from "@/types/api.generated";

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

export type BoardAction =
  | "edit"
  | "delete"
  | "forceDelete"
  | "enable"
  | "allocate"
  | "power"
  | "recover";

export type BoardActionState = {
  allowed: boolean;
  reason?: string;
};

type BoardActionOptions = {
  canForceDelete?: boolean;
  can?: (permission: string) => boolean;
};

const boardActions: BoardAction[] = [
  "edit",
  "delete",
  "forceDelete",
  "enable",
  "allocate",
  "power",
  "recover",
];

const pendingReason = "会话记录仍在同步，请等待补偿完成";

export function getBoardActions(
  board: Pick<AdminBoardSummary, "disabled" | "dtb_disabled">,
  runtime: Runtime | undefined,
  options: BoardActionOptions = {},
): Record<BoardAction, BoardActionState> {
  const action = (allowed: boolean, reason?: string): BoardActionState =>
    allowed ? { allowed: true } : { allowed: false, reason };
  if (!runtime)
    return Object.fromEntries(
      boardActions.map((key) => [key, action(false, "正在读取开发板状态")]),
    ) as Record<BoardAction, BoardActionState>;
  if (runtime.persistence_pending || runtime.persistence_error) {
    return {
      edit: action(false, pendingReason),
      delete: action(false, pendingReason),
      forceDelete: action(false, pendingReason),
      enable: action(false, pendingReason),
      allocate: action(false, pendingReason),
      power: action(false, pendingReason),
      recover: action(false, "请先检查服务器存储并完成补偿"),
    };
  }
  if (runtime.shared_resource_busy)
    return {
      edit: action(false, "共享资源正在被其他开发板占用"),
      delete: action(false, "共享资源正在被其他开发板占用"),
      forceDelete: action(false, "共享资源正在被其他开发板占用"),
      enable: action(false, "共享资源正在被其他开发板占用"),
      allocate: action(false, "共享资源正在被其他开发板占用"),
      power: action(false, "共享资源正在被其他开发板占用"),
      recover: action(false, "共享资源正在被其他开发板占用"),
    };
  const idle = runtime.lease_state === "idle";
  const active = runtime.lease_state === "using" && !!runtime.active_session_id;
  // The backend only permits recovery deletion for an abandoned error state.
  // An error that still owns a session must be recovered through the session
  // lifecycle first, so exposing force delete here would produce a 409.
  const recovery =
    runtime.lease_state === "error" && !runtime.active_session_id;
  const permitted = (key: BoardAction, allowed: boolean, reason?: string) => {
    const permission =
      key === "allocate"
        ? "sessions.manage"
        : key === "power"
          ? "devices.power"
          : "devices.manage";
    return action(
      allowed && (options.can?.(permission) ?? true),
      options.can?.(permission) === false ? "当前账号没有此操作权限" : reason,
    );
  };
  return {
    edit: permitted("edit", idle, idle ? undefined : "开发板当前不可编辑"),
    delete: permitted(
      "delete",
      idle || recovery,
      idle ? undefined : "开发板当前不可删除",
    ),
    forceDelete: permitted(
      "forceDelete",
      active && !!options.canForceDelete,
      active ? undefined : "开发板当前没有可强制结束的会话",
    ),
    enable: permitted(
      "enable",
      idle,
      idle ? undefined : "开发板当前不可启停用",
    ),
    allocate: permitted(
      "allocate",
      idle && !board.disabled,
      "开发板当前不可分配",
    ),
    power: permitted(
      "power",
      idle,
      idle ? undefined : "开发板当前不可执行电源操作",
    ),
    recover: permitted(
      "recover",
      recovery,
      recovery ? undefined : "开发板不需要恢复",
    ),
  };
}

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

export function canDeleteBoard(
  runtime: Runtime | undefined,
  force: boolean,
  can?: (permission: string) => boolean,
) {
  return getBoardActions({ disabled: false, dtb_disabled: false }, runtime, {
    canForceDelete: force,
    can,
  })[force ? "forceDelete" : "delete"].allowed;
}
