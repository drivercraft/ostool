import type { Runtime } from "@/types/api.generated";
import type { LucideIcon } from "lucide-react";
import { api } from "@/api/resources";
import { canDeleteBoard } from "@/apps/admin/features/boards/board-status";
import { admin } from "@/api/events";
import { ConfirmAction } from "@/components/forms";
import { usePermissions } from "@/components/permissions";

export function DeleteBoardAction({
  id,
  revision,
  incarnation,
  icon,
  runtime,
  onDeleted,
}: {
  id: string;
  revision: number;
  incarnation: string;
  icon?: LucideIcon;
  runtime: Runtime | undefined;
  onDeleted?: () => void;
}) {
  const { can } = usePermissions();
  const { rentals, force_delete } = admin.capabilities;
  const force =
    !!force_delete &&
    can("sessions.manage") &&
    (rentals === false || can("rentals.manage"));
  return (
    <ConfirmAction
      permission="devices.manage"
      icon={icon}
      label={icon ? "删除" : "删除开发板"}
      description={
        force
          ? `删除开发板 ${id}？将强制结束其会话${rentals ? "并取消未结束的租赁" : ""}，不等待设备恢复。历史记录将保留。`
          : `删除开发板 ${id} 的配置？`
      }
      disabled={
        !revision || !incarnation || !canDeleteBoard(runtime, force, can)
      }
      action={async () => {
        await api.deleteBoard(id, force, revision, incarnation);
        onDeleted?.();
      }}
    />
  );
}
