import { formatDateTime as date } from "@/utils/time";
import { BoardName } from "@/apps/web/components/board-name";
import { MessageToast } from "@/components/message-toast";
import { useState } from "react";
import { requestStatusLabels } from "@/utils/rental-status";
import { Undo2 } from "lucide-react";
import { api } from "@/api/resources";
import { Badge } from "@/components/ui/badge";
import {
  TextField,
  SelectField,
  DataTable,
  Row,
  Cell,
  ConfirmAction,
  ListDataLoadingContext,
} from "@/components/forms";
import { useServerList } from "@/components/server-list";
import { ListLayoutToggle } from "@/components/list-layout";
import { Heading, RentalActions, MemberList } from "./layout";

const rentalLabels: Record<string, string> = {
  active: "使用期内",
  scheduled: "未开始",
  expired: "已结束",
  cancelled: "已取消",
};
export function MyRentals() {
  return (
    <>
      <Heading
        title="我的租赁"
        text="查看分配给你的开发板及使用时段。"
        action={<RentalActions />}
      />
      <RentalHistory />
    </>
  );
}
export function MyRequests() {
  return (
    <>
      <Heading
        title="租赁申请"
        text="查看你的设备租赁申请及审核结果。"
        action={<RentalActions />}
      />
      <ApplicationHistory />
    </>
  );
}
function RentalHistory() {
  const [search, setSearch] = useState(""),
    [status, setStatus] = useState("");
  const page = useServerList("rentals", { q: search, status }, "account");
  return (
    <>
      <MemberList storageKey="my-rentals">
        <div className="member-list-tools">
          <TextField
            label="搜索我的租赁"
            placeholder="开发板或备注"
            value={search}
            onValue={setSearch}
          />
          <SelectField
            label="租赁状态"
            value={status}
            onValue={setStatus}
            options={[
              { value: "", label: "全部状态" },
              ...Object.entries(rentalLabels).map(([value, label]) => ({
                value,
                label,
              })),
            ]}
          />
          <ListLayoutToggle />
        </div>
        {page.error && <MessageToast message={page.error} />}
        <ListDataLoadingContext.Provider value={page.loading}>
          <DataTable
            rowOffset={page.rowOffset}
            headers={["开发板", "使用时间", "状态", "备注", "操作"]}
            empty={!page.rows.length}
          >
            {page.rows.map((r) => (
              <Row key={r.id}>
                <Cell>
                  <strong>
                    <BoardName id={r.board_id} />
                  </strong>
                </Cell>
                <Cell>
                  {date(r.starts_at)}
                  <br />
                  {date(r.ends_at)}
                </Cell>
                <Cell>
                  <Badge
                    variant={
                      r.status === "active"
                        ? "success"
                        : r.status === "scheduled"
                          ? "info"
                          : "secondary"
                    }
                  >
                    {rentalLabels[r.status]}
                  </Badge>
                </Cell>
                <Cell>{r.notes || "—"}</Cell>
                <Cell>
                  {(r.status === "active" || r.status === "scheduled") && (
                    <ConfirmAction
                      label={r.status === "active" ? "提前结束" : "取消租赁"}
                      description="将释放此预约时段及并发额度，并停止该租赁下的设备会话。"
                      triggerVariant="ghost"
                      action={() => api.releaseRental(r.id)}
                    />
                  )}
                </Cell>
              </Row>
            ))}
          </DataTable>
        </ListDataLoadingContext.Provider>
        <div className="member-list-footer">{page.footer}</div>
      </MemberList>
    </>
  );
}
function ApplicationHistory() {
  const [status, setStatus] = useState("");
  const page = useServerList("rental_requests", { status }, "account");
  return (
    <>
      <MemberList storageKey="my-requests">
        <div className="member-list-tools">
          <SelectField
            label="申请状态"
            value={status}
            onValue={setStatus}
            options={[
              { value: "", label: "全部状态" },
              ...Object.entries(requestStatusLabels).map(([value, label]) => ({
                value,
                label,
              })),
            ]}
          />
          <ListLayoutToggle />
        </div>
        {page.error && <MessageToast message={page.error} />}
        <ListDataLoadingContext.Provider value={page.loading}>
          <DataTable
            rowOffset={page.rowOffset}
            headers={["开发板 / 说明", "申请时段", "状态 / 审核意见", "操作"]}
            empty={!page.rows.length}
          >
            {page.rows.map((r) => (
              <Row key={r.id}>
                <Cell>
                  <strong>
                    <BoardName id={r.board_id} />
                  </strong>
                  <small className="block">{r.notes || "—"}</small>
                </Cell>
                <Cell>
                  {date(r.starts_at)}
                  <br />
                  {date(r.ends_at)}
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
                  <small className="block">{r.decision_note || "—"}</small>
                </Cell>
                <Cell>
                  {r.status === "pending" && (
                    <ConfirmAction
                      label="撤回申请"
                      icon={Undo2}
                      description="撤回后管理员将无法批准这条申请。"
                      triggerVariant="ghost"
                      action={() => api.withdrawRentalRequest(r.id)}
                    />
                  )}
                </Cell>
              </Row>
            ))}
          </DataTable>
        </ListDataLoadingContext.Provider>
        <div className="member-list-footer">{page.footer}</div>
      </MemberList>
    </>
  );
}
