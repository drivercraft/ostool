import { DeleteBoardAction } from "../../components/delete-board-action";
import { CopyBoardAction } from "./CopyBoardAction";
import { PagePanel, EditorFooter } from "@/components/page-panel";
import { useId } from "react";
import { Link, useNavigate, useParams } from "react-router-dom";
import { admin, useResource, useErrors, type Resources } from "@/api/events";
import type { BoardConfigResponse } from "@/types/api.generated";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { Section, TextField, ReloadNotice, Notice } from "@/components/forms";
import { BoardOta } from "./BoardOta";
import { DeviceConnection } from "./DeviceConnection";
import { getBoardActions } from "./board-status";
import { usePermissions } from "@/components/permissions";
import { useBoardEditor } from "./use-board-editor";
import { BasicSettings } from "./BasicSettings";
import { DeviceBinding } from "./DeviceBinding";
import { SerialSettings } from "./SerialSettings";
import { BootSettings } from "./BootSettings";
import { PowerSettings } from "./PowerSettings";

export default function BoardEditor() {
  const { boardId } = useParams();
  const data = useResource("board_editor");
  const error = useErrors().board_editor;
  // Keep the editor mounted when a background refresh fails so its draft stays intact.
  if (boardId && data?.id !== boardId)
    return error ? (
      <ReloadNotice
        label="重试读取"
        onReload={() => admin.refresh(["board_editor"])}
      >
        {error}
      </ReloadNotice>
    ) : (
      <Skeleton className="h-40 w-full" />
    );
  const board = boardId ? (data?.board ?? undefined) : undefined;
  if (boardId && !board)
    return (
      <Notice>
        开发板不存在或已被删除。<Link to="/boards">返回开发板</Link>
      </Notice>
    );
  return (
    <Editor
      key={boardId ?? "new"}
      board={board}
      data={data}
      backgroundError={error}
    />
  );
}
function Editor({
  board,
  data,
  backgroundError,
}: {
  board?: BoardConfigResponse;
  data?: Resources["board_editor"];
  backgroundError?: string;
}) {
  const { can, user } = usePermissions();
  const formId = useId();
  const navigate = useNavigate();
  const fields = useBoardEditor(board, data, backgroundError);
  const {
    editable,
    form,
    setForm,
    set,
    serialWarnings,
    serialOptions,
    chooseSerial,
    matchingSerialPorts,
  } = fields;
  const { conflict } = editable;
  const { pendingCopy, copyError, copy } = fields;
  const runtimes = useResource("runtimes");
  const boardActions = board
    ? getBoardActions(
        { disabled: board.disabled, dtb_disabled: false },
        runtimes?.[board.id],
        { can },
      )
    : undefined;
  if (pendingCopy) {
    if (!copyError) return <Skeleton className="h-40 w-full" />;
    return (
      <Notice>
        {copyError}
        <Button variant="link" onClick={() => copy(null)}>
          返回表单
        </Button>
      </Notice>
    );
  }
  return (
    <PagePanel
      footer={
        <EditorFooter
          status={
            editable.saving
              ? "正在保存…"
              : conflict
                ? "服务器配置已更新，草稿已保留"
                : editable.dirty
                  ? "存在未保存的修改"
                  : ""
          }
        >
          <CopyBoardAction
            board={board}
            saving={editable.saving}
            onCopy={copy}
          />
          {board && !conflict && !editable.saving && (
            <DeleteBoardAction
              id={board.id}
              revision={board.revision}
              incarnation={board.incarnation}
              runtime={runtimes?.[board.id]}
              onDeleted={() => navigate("/boards")}
            />
          )}
          <Button variant="outline" type="button" asChild>
            <Link to="/boards">取消</Link>
          </Button>
          <Button
            type="submit"
            form={formId}
            disabled={
              editable.saving ||
              conflict ||
              (!!boardActions && !boardActions.edit.allowed)
            }
          >
            {editable.saving ? "保存中…" : "保存开发板"}
          </Button>
        </EditorFooter>
      }
    >
      {backgroundError && (
        <Notice>
          {backgroundError}。当前草稿仍保留。
          <Button
            variant="link"
            onClick={() => admin.refresh(["board_editor"])}
          >
            重试读取
          </Button>
        </Notice>
      )}
      {conflict && (
        <ReloadNotice
          onReload={editable.reload}
          label={editable.replaced ? "打开新设备" : "载入最新配置"}
        >
          {editable.replaced
            ? "原设备已被替换。打开新设备将放弃旧草稿。"
            : "服务器配置已被其他操作修改。你的草稿已保留，请载入最新配置后重新编辑。"}
        </ReloadNotice>
      )}
      {serialWarnings.length > 0 && (
        <Notice>
          {serialWarnings.join(" ")}
          {form.disabled && " 当前为禁用草稿，可以保存；启用前需要解除冲突。"}
        </Notice>
      )}
      <form
        id={formId}
        className="board-editor-form"
        onSubmit={(e) => {
          e.preventDefault();
          if (!boardActions || boardActions.edit.allowed)
            void editable.submit();
        }}
      >
        <fieldset
          className="contents"
          disabled={editable.saving && (!board || form.id.trim() !== board.id)}
        >
          <BasicSettings
            form={form}
            editable={editable}
            set={set}
            saving={editable.saving}
          />
          <DeviceBinding
            form={form}
            set={set}
            setForm={setForm}
            board={board}
          />
          <SerialSettings
            form={form}
            set={set}
            matchingSerialPorts={matchingSerialPorts}
            serialOptions={serialOptions}
            chooseSerial={chooseSerial}
            board={board}
          />
          <BootSettings form={form} set={set} setForm={setForm} />
          <PowerSettings
            board={board}
            form={form}
            set={set}
            boardActions={boardActions}
            matchingSerialPorts={matchingSerialPorts}
            serialOptions={serialOptions}
            chooseSerial={chooseSerial}
          />
          {admin.capabilities.board_recovery && (
            <Section title="设备恢复">
              <TextField
                label="释放后恢复命令"
                fullWidth
                value={form.reset_command}
                onValue={(v) => setForm((f) => ({ ...f, reset_command: v }))}
                hint="在关闭动作完成后执行的幂等恢复命令；按键模式不确认实际断电。纯 RAM 启动可留空。"
                placeholder="可选"
              />
            </Section>
          )}
        </fieldset>
      </form>
      {admin.capabilities.device_connections &&
        board?.network_identity &&
        board.boot.kind === "httpboot" && (
          <>
            {data?.device_connection === undefined ? (
              <Notice>正在读取设备认证配置…</Notice>
            ) : (
              <DeviceConnection
                key={`${user?.id}:${board.id}`}
                id={board.id}
                source={data.device_connection}
                sourceReplaced={data.replaced}
                confirmingDelete={data.confirmingDelete}
              />
            )}
            <BoardOta boardId={board.id} />
          </>
        )}
    </PagePanel>
  );
}
