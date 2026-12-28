import type { Runtime } from "@/types/api.generated";
import { DeleteBoardAction } from "../../components/delete-board-action";
import { Copy, Terminal, Calendar, FileText } from "lucide-react";
import { ListActions } from "@/components/list-actions";
import { usePermissions } from "@/components/permissions";
import { Pencil as ActionEdit, Trash2 as ActionDelete } from "lucide-react";
import { RowAction } from "@/components/row-action";
import { EnableAction } from "@/components/enable-action";
import { ForceReleaseAction } from "@/components/force-release-action";
import { useNavigate } from "react-router-dom";
import { api } from "@/api/resources";
import { ApiRequestError } from "@/api/transport/http";
import { admin } from "@/api/events";
import { getBoardActions } from "./board-status";
import type { AdminBoardSummary } from "@/types/api.generated";

export function BoardActions({
  b,
  runtime,
}: {
  b: AdminBoardSummary;
  runtime?: Runtime;
}) {
  const { can } = usePermissions(),
    navigate = useNavigate();
  const actions = getBoardActions(b, runtime, {
    can,
    canForceDelete: admin.capabilities.force_delete,
  });
  return (
    <ListActions
      edit={
        <RowAction
          key="修改"
          label="修改"
          disabled={!actions.edit.allowed}
          permission="devices.manage"
          icon={ActionEdit}
          to={`/boards/${encodeURIComponent(b.id)}`}
        />
      }
      enable={
        <EnableAction
          enabled={!b.disabled}
          name={`开发板 ${b.id}`}
          onError={(error) => {
            if (
              error instanceof ApiRequestError &&
              error.code === "serial_port_conflict"
            )
              navigate(`/boards/${encodeURIComponent(b.id)}`);
          }}
          permission="devices.manage"
          disabled={!b.revision || !b.incarnation || !actions.enable.allowed}
          action={(enabled) =>
            api.setBoardDisabled(b.id, !enabled, b.revision, b.incarnation)
          }
        />
      }
    >
      <RowAction
        key="基于此新建"
        label="基于此新建"
        icon={Copy}
        permission="devices.manage"
        to={`/boards/new?copy=${encodeURIComponent(b.id)}`}
      />
      <RowAction
        key="转到会话"
        label="转到会话"
        icon={Terminal}
        permission="sessions.read"
        to={`/sessions?board=${encodeURIComponent(b.id)}`}
      />
      <RowAction
        key="转到租赁"
        label="转到租赁"
        icon={Calendar}
        permission="rentals.read"
        to={`/rentals?board=${encodeURIComponent(b.id)}`}
      />
      {admin.capabilities.device_documents && (
        <RowAction
          key="转到设备文档"
          label="转到设备文档"
          icon={FileText}
          permission="devices.read"
          to={`/device-documents/${encodeURIComponent(b.id)}`}
        />
      )}
      <DeleteBoardAction
        icon={ActionDelete}
        id={b.id}
        revision={b.revision}
        incarnation={b.incarnation}
        runtime={runtime}
      />
      {admin.capabilities.force_end && runtime?.active_session_id && (
        <ForceReleaseAction
          key="force-release"
          sessionId={runtime.active_session_id!}
          boardId={b.id}
        />
      )}
    </ListActions>
  );
}
