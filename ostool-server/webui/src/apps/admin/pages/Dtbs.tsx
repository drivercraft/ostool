import { isStudio } from "@/api/studio";
import { EnableAction } from "@/components/enable-action";
import { Badge } from "@/components/ui/badge";
import { CircuitBoard } from "lucide-react";
import { ListActions } from "@/components/list-actions";
import { Pencil as ActionEdit, Trash2 as ActionDelete } from "lucide-react";
import { RowAction } from "@/components/row-action";
import { PagePanel } from "@/components/page-panel";
import { useListPage } from "@/components/list-pagination";
import { ListToolbar } from "@/components/list-toolbar";
import { useRef, useState } from "react";
import { api } from "@/api/client";
import { useList } from "@/api/events";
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
  useAction,
} from "@/components/forms";
import type { DtbFileResponse } from "@/types/api";
export function validateFile(file: File | null) {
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
  const [name, setName] = useState("");
  const [file, setFile] = useState<File | null>(null);
  const task = useAction();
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
      <Dialog
        open={open}
        onOpenChange={(v) => {
          if (!task.pending) setOpen(v);
        }}
      >
        <DialogContent>
          <DialogHeader>
            <DialogTitle>上传 DTB</DialogTitle>
          </DialogHeader>
          <DialogBody>
            <DialogDescription>单个文件最大 10 MiB。</DialogDescription>
            <FormGrid>
              <TextField
                label="文件"
                type="file"
                accept=".dtb,application/octet-stream"
                onChange={(e) => {
                  const f = e.target.files?.[0] ?? null;
                  setFile(f);
                  if (f) setName(f.name);
                }}
              />
              <TextField label="文件名" value={name} onValue={setName} />
            </FormGrid>
          </DialogBody>
          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              onClick={() => setOpen(false)}
              disabled={task.pending}
            >
              取消
            </Button>
            <Button
              type="button"
              disabled={task.pending}
              onClick={() =>
                void task.run(async () => {
                  if (!file) throw new Error("请选择 DTB 文件");
                  validateFile(file);
                  const result = await api.createDtb(
                    name.trim() || file.name,
                    file,
                  );
                  onUploaded?.(result.name);
                  setOpen(false);
                  setFile(null);
                  setName("");
                }, "DTB 已上传")
              }
            >
              {task.pending ? "上传中…" : "上传"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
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
              <Cell>{new Date(d.updated_at).toLocaleString()}</Cell>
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
                    !isStudio && (
                      <EnableAction
                        enabled={!d.disabled}
                        name={`DTB ${d.name}`}
                        permission="dtbs.manage"
                        action={(enabled) =>
                          api.setDtbDisabled(d.name, !enabled)
                        }
                      />
                    )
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
                    action={() => api.deleteDtb(d.name)}
                  />
                </ListActions>
              </Cell>
            </Row>
          ))}
        </DataTable>
      </PagePanel>
      {editing && (
        <EditDtb
          key={editing.name}
          dtb={editing}
          close={() => setEditing(null)}
        />
      )}
    </>
  );
}
function EditDtb({ dtb, close }: { dtb: DtbFileResponse; close: () => void }) {
  const [name, setName] = useState(dtb.name);
  const file = useRef<File | null>(null);
  const task = useAction();
  return (
    <Dialog
      open
      onOpenChange={(v) => {
        if (!v && !task.pending) close();
      }}
    >
      <DialogContent>
        <DialogHeader>
          <DialogTitle>修改 DTB</DialogTitle>
        </DialogHeader>
        <DialogBody>
          <DialogDescription>
            可重命名或替换文件，单个文件最大 10 MiB。
          </DialogDescription>
          <FormGrid>
            <TextField label="文件名" value={name} onValue={setName} />
            <TextField
              label="替换文件"
              type="file"
              accept=".dtb,application/octet-stream"
              onChange={(e) => {
                file.current = e.target.files?.[0] ?? null;
                if (file.current) setName(file.current.name);
              }}
            />
          </FormGrid>
        </DialogBody>
        <DialogFooter>
          <Button variant="outline" onClick={close} disabled={task.pending}>
            取消
          </Button>
          <Button
            disabled={task.pending}
            onClick={() =>
              void task.run(async () => {
                validateFile(file.current);
                if (!name.trim()) throw new Error("文件名不能为空");
                if (name === dtb.name && !file.current)
                  throw new Error("请修改文件名或选择替换文件");
                await api.updateDtb(dtb.name, name, file.current);
                close();
              }, "DTB 已更新")
            }
          >
            保存修改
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
