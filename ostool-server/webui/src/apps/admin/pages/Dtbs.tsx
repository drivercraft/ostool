import { useForm } from "react-hook-form";
import { mutateDtb } from "@/api/resources/dtbs";
import { formatDateTime } from "@/utils/time";
import { EnableAction } from "@/components/enable-action";
import { Badge } from "@/components/ui/badge";
import { CircuitBoard } from "lucide-react";
import { ListActions } from "@/components/list-actions";
import { Pencil as ActionEdit, Trash2 as ActionDelete } from "lucide-react";
import { RowAction } from "@/components/row-action";
import { PagePanel } from "@/components/page-panel";
import { useListPage } from "@/components/list-pagination";
import { ListToolbar } from "@/components/list-toolbar";
import { useEffect, useRef, useState } from "react";
import { api } from "@/api/resources";
import { admin, useList } from "@/api/events";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogHeader,
  DialogBody,
  DialogTitle,
  DialogDescription,
  DialogFooter,
} from "@/components/ui/dialog";
import {
  DataTable,
  Row,
  Cell,
  ConfirmAction,
  TextField,
  FormGrid,
  runAction,
} from "@/components/forms";
import type { DtbFileResponse } from "@/types/api.generated";
export function validateFile(file: File | null) {
  if (file?.size === 0) throw new Error("DTB 文件不能为空");
  if (file && file.size > 10 * 1024 * 1024)
    throw new Error("DTB 文件大小不能超过 10 MiB");
}
export function DtbUpload({
  onUploaded,
  disabled = false,
}: {
  onUploaded?: (name: string) => void;
  disabled?: boolean;
}) {
  const [open, setOpen] = useState(false);
  return (
    <>
      <Button
        permission="dtbs.manage"
        type="button"
        variant="outline"
        disabled={disabled}
        onClick={() => setOpen(true)}
      >
        上传 DTB
      </Button>
      {open && (
        <DtbDialog onUploaded={onUploaded} close={() => setOpen(false)} />
      )}
    </>
  );
}
export default function Dtbs() {
  const dtbs = useList("dtbs");
  const [search, setSearch] = useState("");
  const filtered = dtbs.filter((d) =>
    d.name.toLowerCase().includes(search.toLowerCase()),
  );
  const [editing, setEditing] = useState<DtbFileResponse | null>(null);
  const pagination = useListPage(filtered, search);
  return (
    <>
      <PagePanel
        table
        toolbar={
          <ListToolbar
            actions={<DtbUpload />}
            count={`${filtered.length} 个文件`}
          >
            <TextField
              label="搜索 DTB"
              value={search}
              onValue={setSearch}
              placeholder="按文件名筛选"
            />
          </ListToolbar>
        }
        footer={pagination.footer}
        scrollKey={pagination.viewKey}
      >
        <DataTable
          rowOffset={pagination.rowOffset}
          headers={[
            "名称",
            "状态",
            "大小",
            "更新时间",
            "TFTP 路径模板",
            "操作",
          ]}
          empty={!filtered.length}
        >
          {pagination.rows.map((d) => (
            <Row key={d.name}>
              <Cell className="mono">{d.name}</Cell>
              <Cell>
                <Badge variant={d.disabled ? "secondary" : "success"}>
                  {d.disabled ? "已禁用" : "已启用"}
                </Badge>
              </Cell>
              <Cell>{formatSize(d.size)}</Cell>
              <Cell>{formatDateTime(d.updated_at)}</Cell>
              <Cell className="mono">{d.relative_tftp_path_template}</Cell>
              <Cell>
                <ListActions
                  edit={
                    <RowAction
                      key="修改"
                      label="修改"
                      permission="dtbs.manage"
                      icon={ActionEdit}
                      onClick={() => setEditing(d)}
                    />
                  }
                  enable={
                    <EnableAction
                      enabled={!d.disabled}
                      name={`DTB ${d.name}`}
                      permission="dtbs.manage"
                      action={(enabled) =>
                        mutateDtb(admin, d.name, () =>
                          api.setDtbDisabled(d.name, !enabled),
                        )
                      }
                    />
                  }
                >
                  <RowAction
                    key="转到开发板"
                    label="转到开发板"
                    icon={CircuitBoard}
                    permission="devices.read"
                    to="/boards"
                  />
                  <ConfirmAction
                    permission="dtbs.manage"
                    icon={ActionDelete}
                    label="删除"
                    description={`删除 DTB ${d.name}？已被板卡引用的文件不能删除。`}
                    action={() =>
                      mutateDtb(admin, d.name, async () => {
                        await api.deleteDtb(d.name);
                        return null;
                      })
                    }
                  />
                </ListActions>
              </Cell>
            </Row>
          ))}
        </DataTable>
      </PagePanel>
      {editing && (
        <DtbDialog
          key={editing.name}
          dtb={editing}
          close={() => setEditing(null)}
        />
      )}
    </>
  );
}
function DtbDialog({
  dtb,
  close,
  onUploaded,
}: {
  dtb?: DtbFileResponse;
  close: () => void;
  onUploaded?: (name: string) => void;
}) {
  const form = useForm({
    defaultValues: { name: dtb?.name ?? "", file: null as File | null },
  });
  const { file } = form.watch();
  const { isSubmitting } = form.formState;
  const [sent, setSent] = useState(0);
  const active = useRef<AbortController | null>(null);
  useEffect(() => () => active.current?.abort(), []);

  async function save({ name, file }: { name: string; file: File | null }) {
    validateFile(file);
    const target = name.trim() || (dtb ? "" : file?.name);
    if (!dtb && !file) throw new Error("请选择 DTB 文件");
    if (!target) throw new Error("文件名不能为空");
    if (target === dtb?.name && !file)
      throw new Error("请修改文件名或选择替换文件");
    // The DTB name is sent as an HTTP header, including on rename.
    if (!/^[\x20-\x7e]+\.dtb$/.test(target) || /[/\\]/.test(target))
      throw new Error("请使用不含路径的 ASCII 文件名，并以 .dtb 结尾");

    const controller = new AbortController();
    active.current = controller;
    setSent(0);
    const options = { signal: controller.signal, uploadProgress: setSent };
    try {
      const current = admin.mutationScope();
      const result = await mutateDtb(admin, dtb?.name ?? target, () =>
        dtb
          ? api.updateDtb(dtb.name, target, file, options)
          : api.createDtb(target, file!, options),
      );
      if (!current()) return;
      onUploaded?.(result.name);
      close();
    } finally {
      active.current = null;
    }
  }

  const sending = file && sent < file.size;
  return (
    <Dialog
      open
      onOpenChange={(v) => {
        if (!v && !isSubmitting) close();
      }}
    >
      <DialogContent showCloseButton={!isSubmitting}>
        <DialogHeader>
          <DialogTitle>{dtb ? "修改 DTB" : "上传 DTB"}</DialogTitle>
        </DialogHeader>
        <DialogBody>
          <DialogDescription>
            {dtb && "可重命名或替换文件，"}单个文件最大 10 MiB。
          </DialogDescription>
          <FormGrid>
            <TextField
              label={dtb ? "替换文件" : "文件"}
              type="file"
              accept=".dtb,application/octet-stream"
              disabled={isSubmitting}
              onChange={(e) => {
                const selected = e.target.files?.[0] ?? null;
                form.setValue("file", selected);
                if (selected) form.setValue("name", selected.name);
              }}
            />
            <TextField
              label="文件名"
              {...form.register("name")}
              disabled={isSubmitting}
            />
          </FormGrid>
          {isSubmitting && (
            <div
              className="grid gap-1 text-sm text-muted-foreground"
              role="status"
            >
              {sending
                ? sent
                  ? `正在发送 ${formatSize(sent)} / ${formatSize(file.size)}`
                  : "等待发送文件…"
                : file
                  ? "文件已发送，等待服务器确认…"
                  : "等待服务器确认…"}
              <progress
                className="w-full accent-primary"
                aria-label="DTB 请求进度"
                max={file?.size ?? 1}
                value={sending ? sent : undefined}
              />
            </div>
          )}
        </DialogBody>
        <DialogFooter>
          <Button
            type="button"
            variant="outline"
            onClick={() => (isSubmitting ? active.current?.abort() : close())}
          >
            {isSubmitting ? "取消请求" : "取消"}
          </Button>
          <Button
            type="button"
            disabled={isSubmitting}
            onClick={form.handleSubmit((values) =>
              runAction(() => save(values), dtb ? "DTB 已更新" : "DTB 已上传"),
            )}
          >
            {isSubmitting
              ? sending
                ? "上传中…"
                : "保存中…"
              : dtb
                ? "保存修改"
                : "上传"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
function formatSize(n: number) {
  return n < 1024
    ? `${n} B`
    : n < 1024 * 1024
      ? `${(n / 1024).toFixed(1)} KiB`
      : `${(n / 1024 / 1024).toFixed(1)} MiB`;
}
