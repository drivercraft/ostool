import { formatDateTime } from "@/utils/time";
import { ListActions } from "@/components/list-actions";
import { CircuitBoard } from "lucide-react";
import { MessageToast } from "@/components/message-toast";
import { Badge } from "@/components/ui/badge";
import { Check as ActionApprove, X as ActionReject } from "lucide-react";
import { RowAction } from "@/components/row-action";
import { useState } from "react";
import { queryFilter, useListQuery } from "@/components/list-query";
import { api } from "@/api/resources";
import type { RentalRequest } from "@/types/api.generated";
import { PagePanel } from "@/components/page-panel";
import { ListToolbar } from "@/components/list-toolbar";
import { useServerList } from "@/components/server-list";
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
  TextField,
  TextareaField,
  SelectField,
  DataTable,
  Row,
  Cell,
  useAction,
} from "@/components/forms";
import { requestStatusLabels } from "@/utils/rental-status";
export default function RentalRequests() {
  const [query, setQuery] = useListQuery();
  const status = queryFilter(query, "status", Object.keys(requestStatusLabels));
  const setStatus = (status: string) => setQuery({ status });
  const [search, setSearch] = useState("");
  const [editor, setEditor] = useState<{
      request: RentalRequest;
      decision: "approve" | "reject";
    } | null>(null),
    [note, setNote] = useState("");
  const task = useAction();
  const page = useServerList("rental_requests", { q: search, status });
  function open(request: RentalRequest, decision: "approve" | "reject") {
    setNote("");
    setEditor({ request, decision });
  }
  return (
    <>
      {page.error && <MessageToast message={page.error} />}
      <PagePanel
        table
        loading={page.loading}
        updating={page.updating}
        toolbar={
          <ListToolbar count={`${page.total} 条`}>
            <TextField
              label="搜索申请"
              placeholder="开发板、邮箱或说明"
              value={search}
              onValue={setSearch}
            />
            <SelectField
              label="申请状态"
              value={status}
              onValue={setStatus}
              options={[
                { value: "", label: "全部状态" },
                ...Object.entries(requestStatusLabels).map(
                  ([value, label]) => ({ value, label }),
                ),
              ]}
            />
          </ListToolbar>
        }
        footer={page.footer}
      >
        <DataTable
          rowOffset={page.rowOffset}
          headers={[
            "申请用户",
            "开发板 / 说明",
            "申请时段",
            "状态",
            "审核意见",
            "操作",
          ]}
          empty={!page.rows.length}
        >
          {page.rows.map((r) => (
            <Row key={r.id}>
              <Cell>{r.user_email}</Cell>
              <Cell>
                <strong>{r.board_id}</strong>
                <small className="block">{r.notes || "—"}</small>
              </Cell>
              <Cell>
                {formatDateTime(r.starts_at)}
                <br />
                {formatDateTime(r.ends_at)}
              </Cell>
              <Cell>
                <Badge
                  variant={
                    r.status === "approved" || r.status === "auto_approved"
                      ? "success"
                      : r.status === "pending"
                        ? "warning"
                        : r.status === "rejected"
                          ? "destructive"
                          : "secondary"
                  }
                >
                  {requestStatusLabels[r.status]}
                </Badge>
              </Cell>
              <Cell>{r.decision_note || "—"}</Cell>
              <Cell>
                <ListActions
                  primary={
                    r.status === "pending"
                      ? [
                          <RowAction
                            key="批准"
                            label="同意"
                            permission="requests.manage"
                            icon={ActionApprove}
                            onClick={() => open(r, "approve")}
                          />,
                          <RowAction
                            key="拒绝"
                            label="拒绝"
                            permission="requests.manage"
                            icon={ActionReject}
                            onClick={() => open(r, "reject")}
                          />,
                        ]
                      : []
                  }
                >
                  <RowAction
                    key="转到开发板"
                    label="转到开发板"
                    icon={CircuitBoard}
                    permission="devices.manage"
                    to={`/boards/${encodeURIComponent(r.board_id)}`}
                  />
                </ListActions>
              </Cell>
            </Row>
          ))}
        </DataTable>
      </PagePanel>
      <Dialog
        open={!!editor}
        onOpenChange={(open) => {
          if (!open && !task.pending) setEditor(null);
        }}
      >
        <DialogContent>
          <DialogHeader>
            <DialogTitle>
              {editor?.decision === "approve" ? "同意租赁申请" : "拒绝租赁申请"}
            </DialogTitle>
          </DialogHeader>
          <DialogBody>
            <DialogDescription>
              {editor?.request.user_email} · {editor?.request.board_id}
              。批准时重新检查时间冲突并创建正式租赁。
            </DialogDescription>
            <TextareaField label="审核意见" value={note} onValue={setNote} />
          </DialogBody>
          <DialogFooter>
            <Button
              variant="outline"
              disabled={task.pending}
              onClick={() => setEditor(null)}
            >
              取消
            </Button>
            <Button
              disabled={task.pending}
              onClick={async () => {
                if (
                  editor &&
                  (await task.run(
                    () =>
                      api.reviewRentalRequest(
                        editor.request.id,
                        editor.decision,
                        note,
                      ),
                    "申请已处理",
                  ))
                )
                  setEditor(null);
              }}
            >
              确认审核
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  );
}
