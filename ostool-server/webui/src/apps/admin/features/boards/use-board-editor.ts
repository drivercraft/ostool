import { ApiRequestError } from "@/api/transport/http";
import { boardSaved } from "@/api/resources/boards";
import { useEffect, useMemo, useState } from "react";
import { toast } from "sonner";
import { useNavigate, useSearchParams } from "react-router-dom";
import { api } from "@/api/resources";
import { admin, type Resources } from "@/api/events";
import {
  defaultFormState,
  boardToFormState,
  buildRequestPayload,
  validateForm,
  type BoardEditorFormState,
} from "./board-form";
import type { BoardConfigResponse } from "@/types/api.generated";
import { getBoardActions } from "./board-status";
import { useAdminEdit } from "../../hooks/use-admin-edit";
import { useEditableResource } from "../../hooks/use-editable-resource";
import { useBoardSerial } from "./use-board-serial";

export function useBoardEditor(
  board?: BoardConfigResponse,
  source?: Resources["board_editor"],
  sourceError?: string,
) {
  const navigate = useNavigate();
  const [query, setQuery] = useSearchParams();
  const requiresConnection = admin.capabilities.http_boot_requires_connection;
  const mac = query.get("mac");
  const initial = useMemo(() => {
    if (board) return boardToFormState(board);
    const form = defaultFormState();
    if (mac) {
      form.boot_kind = "httpboot";
      form.network_mac = mac;
      form.disabled = !!requiresConnection;
    }
    return form;
  }, [board, mac, requiresConnection]);
  const editable = useEditableResource({
    ...useAdminEdit("board_editor", board?.id ?? "new", "已保存开发板"),
    fieldError: (error) =>
      error instanceof ApiRequestError &&
      error.code === "conflict" &&
      error.message.includes("already exists")
        ? "id"
        : undefined,
    sourceReplaced: source?.replaced,
    source: {
      value: initial,
      revision: board?.revision ?? 0,
      incarnation: board?.incarnation,
    },
    refresh: () => admin.refresh(["board_editor"]),
    save: async (form, baseline) => {
      const error = validateForm(form);
      if (error) throw new Error(error);
      const payload = buildRequestPayload(
        form,
        board ? baseline.revision : undefined,
        baseline.incarnation,
      );
      const saved = board
        ? await api.updateBoard(board.id, payload)
        : await api.createBoard(payload);
      if (board) boardSaved(admin, board, saved);
      const savedState = {
        ...boardToFormState(saved),
        ...(saved.boot.kind === "httpboot"
          ? {
              serial_enabled: form.serial_enabled,
              serial_key_kind: form.serial_key_kind,
              serial_key_value: form.serial_key_value,
              serial_baud_rate: form.serial_baud_rate,
              axloader_serial_parameters_enabled:
                form.axloader_serial_parameters_enabled,
              axloader_baud_rate: form.axloader_baud_rate,
              axloader_data_bits: form.axloader_data_bits,
              axloader_parity: form.axloader_parity,
              axloader_stop_bits: form.axloader_stop_bits,
              axloader_flow_control: form.axloader_flow_control,
            }
          : {}),
      };
      return {
        value: savedState,
        revision: saved.revision,
        incarnation: saved.incarnation,
      };
    },
    onSaved: ({ value }) => {
      if (board?.id !== value.id)
        navigate(`/boards/${encodeURIComponent(value.id)}`);
    },
  });
  const { draft: form } = editable;
  const setForm = (value: React.SetStateAction<BoardEditorFormState>) =>
    editable.form.setValues(value, { shouldDirty: true });
  function set<K extends keyof BoardEditorFormState>(
    key: K,
    value: BoardEditorFormState[K],
  ) {
    setForm((f) => ({ ...f, [key]: value }));
  }
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const copyId = !board ? query.get("copy") : null;
  const pendingCopy = copyId !== copiedId ? copyId : null;
  useEffect(() => {
    if (
      !pendingCopy ||
      sourceError ||
      source?.id !== pendingCopy ||
      !source.board
    )
      return;
    const next = boardToFormState(source.board);
    next.id = "";
    if (mac) next.network_mac = mac;
    if (requiresConnection && next.boot_kind === "httpboot")
      next.disabled = true;
    setForm(next);
    setCopiedId(pendingCopy);
    toast.success("已复制开发板配置，请确认设备绑定后保存");
  }, [pendingCopy, source, sourceError, requiresConnection, mac]);
  const copyError =
    sourceError ||
    (source?.id === pendingCopy && !source.board
      ? "复制来源不存在或已删除。"
      : undefined);
  function copy(id: string | null) {
    if (board && id) {
      navigate("/boards/new?copy=" + encodeURIComponent(id));
      return;
    }
    setCopiedId(null);
    const next = new URLSearchParams(query);
    if (id) next.set("copy", id);
    else next.delete("copy");
    setQuery(next, { replace: !id });
  }
  const serialFields = useBoardSerial(board, form, setForm);
  return {
    board,
    editable,
    pendingCopy,
    copyError,
    copy,
    form,
    setForm,
    set,
    ...serialFields,
  };
}
export type BoardFields = ReturnType<typeof useBoardEditor> & {
  boardActions?: ReturnType<typeof getBoardActions>;
};
