import { Controller } from "react-hook-form";
import { formatDateTime } from "@/utils/time";
import { ListActions } from "@/components/list-actions";
import { RowAction } from "@/components/row-action";
import { Pencil, CircuitBoard, Plus, Trash2 } from "lucide-react";
import { useListPage } from "@/components/list-pagination";
import { useEditableResource } from "../../hooks/use-editable-resource";
import { useAdminEdit } from "../../hooks/use-admin-edit";
import { useEffect, useId, useState } from "react";
import { Link, useParams } from "react-router-dom";
import { api } from "@/api/resources";
import { admin, useList, useResource, useErrors } from "@/api/events";
import type {
  DeviceDocument,
  AdminDeviceDocumentView,
} from "@/types/api.generated";
import { ListToolbar } from "@/components/list-toolbar";
import { PagePanel, EditorFooter } from "@/components/page-panel";
import { Button } from "@/components/ui/button";
import {
  TextField,
  ReloadNotice,
  FormRow,
  TextareaField,
  Section,
  Notice,
  DataTable,
  Row,
  Cell,
} from "@/components/forms";
import { Skeleton } from "@/components/ui/skeleton";

export default function DeviceDocuments() {
  const { boardId } = useParams();
  return boardId ? (
    <DocumentDetail key={boardId} id={boardId} />
  ) : (
    <DocumentList />
  );
}

function DocumentList() {
  const boards = useList("boards");
  const summaries = useResource("device_documents") ?? {};
  const [search, setSearch] = useState("");
  const filtered = boards.filter((board) =>
    `${board.id} ${board.board_type}`
      .toLowerCase()
      .includes(search.toLowerCase()),
  );
  const pagination = useListPage(filtered, search);
  return (
    <PagePanel
      table
      toolbar={
        <ListToolbar count={`共 ${filtered.length} 台设备`}>
          <TextField label="搜索设备文档" value={search} onValue={setSearch} />
        </ListToolbar>
      }
      footer={pagination.footer}
      scrollKey={pagination.viewKey}
    >
      <DataTable
        rowOffset={pagination.rowOffset}
        headers={["开发板", "公开标题", "文档状态", "文档更新时间", "操作"]}
        empty={!filtered.length}
      >
        {pagination.rows.map((board) => (
          <Row key={board.id}>
            <Cell>
              <strong>{board.id}</strong>
              <small>{board.board_type}</small>
            </Cell>
            <Cell>{summaries[board.id]?.title || "尚未填写"}</Cell>
            <Cell>{summaries[board.id] ? "已发布" : "待编写"}</Cell>
            <Cell>{formatDateTime(summaries[board.id]?.updated_at)}</Cell>
            <Cell>
              <ListActions
                edit={
                  <RowAction
                    label="修改"
                    icon={Pencil}
                    permission="devices.manage"
                    to={`/device-documents/${encodeURIComponent(board.id)}`}
                  />
                }
              >
                <RowAction
                  label="转到开发板"
                  icon={CircuitBoard}
                  permission="devices.manage"
                  to={`/boards/${encodeURIComponent(board.id)}`}
                />
              </ListActions>
            </Cell>
          </Row>
        ))}
      </DataTable>
    </PagePanel>
  );
}
function DocumentDetail({ id }: { id: string }) {
  const selected = useResource("device_document");
  const error = useErrors().device_document;
  useEffect(() => {
    admin.setDeviceDocument(id);
    return () => admin.setDeviceDocument(null);
  }, [id]);
  if (selected && "id" in selected && selected.id === id)
    return (
      <Notice>
        开发板不存在或已删除。<Link to="/device-documents">返回设备文档</Link>
      </Notice>
    );
  const retry = error && (
    <ReloadNotice label="重试" onReload={refreshDocument}>
      {error}
    </ReloadNotice>
  );
  if (!selected || !("board_id" in selected) || selected.board_id !== id)
    return retry || <Skeleton className="h-64 w-full" />;
  return (
    <>
      {retry}
      <DocumentEditor source={selected} />
    </>
  );
}

function DocumentEditor({ source }: { source: AdminDeviceDocumentView }) {
  const formId = useId();
  const editable = useEditableResource({
    ...useAdminEdit("device_document", source.board_id, "设备文档已发布"),
    source: documentSnapshot(source),
    refresh: refreshDocument,
    save: async (draft, baseline) =>
      documentSnapshot(
        await api.saveDeviceDocument(
          source.board_id,
          baseline.revision,
          baseline.incarnation!,
          draft,
        ),
      ),
  });
  const { draft, form, conflict, replaced } = editable;
  const set = <K extends keyof DeviceDocument>(
    key: K,
    value: DeviceDocument[K],
  ) => form.setValues({ [key]: value }, { shouldDirty: true });
  return (
    <PagePanel
      footer={
        <EditorFooter
          status={conflict ? "已有更新，草稿已保留" : "保存后发布到设备详情页"}
        >
          <Button asChild variant="outline">
            <a
              href={`/devices/${encodeURIComponent(source.board_id)}`}
              target="_blank"
              rel="noreferrer"
            >
              查看详情页
            </a>
          </Button>
          <Button asChild variant="outline">
            <Link to="/device-documents">返回文档列表</Link>
          </Button>
          <Button
            form={formId}
            type="submit"
            permission="devices.manage"
            disabled={editable.saving || conflict}
          >
            保存并发布
          </Button>
        </EditorFooter>
      }
    >
      {conflict && (
        <ReloadNotice
          onReload={editable.reload}
          label={replaced ? "打开新设备" : "载入最新文档"}
        >
          {replaced
            ? "原设备已被替换。打开新设备将放弃旧草稿。"
            : "文档已被其他管理员更新，当前输入已保留。"}
        </ReloadNotice>
      )}
      <form
        id={formId}
        onSubmit={(event) => {
          event.preventDefault();
          void editable.submit();
        }}
      >
        <Section
          title="公开介绍"
          hint={`${source.board_id} · 以下内容将公开显示在设备详情页。`}
        >
          <Controller
            control={form.control}
            name="title"
            render={({ field }) => (
              <TextField
                label="公开标题"
                fullWidth
                value={field.value}
                onValue={field.onChange}
                maxLength={160}
              />
            )}
          />
          <Controller
            control={form.control}
            name="summary"
            render={({ field }) => (
              <TextareaField
                label="设备简介"
                rows={3}
                value={field.value}
                onValue={field.onChange}
                maxLength={600}
              />
            )}
          />
          <Controller
            control={form.control}
            name="description"
            render={({ field }) => (
              <TextareaField
                label="详细介绍"
                rows={10}
                value={field.value}
                onValue={field.onChange}
                maxLength={16000}
              />
            )}
          />
          <Controller
            control={form.control}
            name="image_url"
            render={({ field }) => (
              <TextField
                label="设备图片地址"
                fullWidth
                value={field.value}
                onValue={field.onChange}
                hint="站内图片路径或 HTTPS 图片地址；不填时展示开发板示意图。"
                maxLength={2048}
              />
            )}
          />
        </Section>
        <Section title="设备亮点" hint="用简短的文字说明设备特点，最多 8 项。">
          {draft.highlights.map((value, index) => (
            <FormRow key={index}>
              <TextField
                label={`亮点 ${index + 1}`}
                value={value}
                maxLength={240}
                onValue={(v) =>
                  set(
                    "highlights",
                    draft.highlights.map((old, i) => (i === index ? v : old)),
                  )
                }
              />
              <Button
                type="button"
                variant="ghost"
                size="icon"
                aria-label={`删除亮点 ${index + 1}`}
                onClick={() =>
                  set(
                    "highlights",
                    draft.highlights.filter((_, i) => i !== index),
                  )
                }
              >
                <Trash2 />
              </Button>
            </FormRow>
          ))}
          <Button
            type="button"
            variant="outline"
            disabled={draft.highlights.length >= 8}
            onClick={() => set("highlights", [...draft.highlights, ""])}
          >
            <Plus />
            添加亮点
          </Button>
        </Section>
        <Section
          title="公开参数"
          hint="填写已确认的硬件规格，参数名称和值成对展示。"
        >
          {draft.specifications.map((item, index) => (
            <FormRow key={index}>
              <TextField
                label={`参数名称 ${index + 1}`}
                value={item.name}
                maxLength={80}
                onValue={(v) =>
                  set(
                    "specifications",
                    draft.specifications.map((old, i) =>
                      i === index ? { ...old, name: v } : old,
                    ),
                  )
                }
              />
              <TextField
                label={`参数值 ${index + 1}`}
                value={item.value}
                maxLength={400}
                onValue={(v) =>
                  set(
                    "specifications",
                    draft.specifications.map((old, i) =>
                      i === index ? { ...old, value: v } : old,
                    ),
                  )
                }
              />
              <Button
                type="button"
                variant="ghost"
                size="icon"
                aria-label={`删除参数 ${index + 1}`}
                onClick={() =>
                  set(
                    "specifications",
                    draft.specifications.filter((_, i) => i !== index),
                  )
                }
              >
                <Trash2 />
              </Button>
            </FormRow>
          ))}
          <Button
            type="button"
            variant="outline"
            disabled={draft.specifications.length >= 32}
            onClick={() =>
              set("specifications", [
                ...draft.specifications,
                { name: "", value: "" },
              ])
            }
          >
            <Plus />
            添加参数
          </Button>
        </Section>
      </form>
    </PagePanel>
  );
}

function refreshDocument() {
  admin.refresh(["device_document"]);
}
function documentSnapshot(source: AdminDeviceDocumentView) {
  const value: DeviceDocument = source.document ?? {
    title: "",
    summary: "",
    description: "",
    image_url: "",
    highlights: [],
    specifications: [],
  };
  return { value, revision: source.revision, incarnation: source.incarnation };
}
