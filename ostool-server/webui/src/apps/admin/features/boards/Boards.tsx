import type { Runtime } from "@/types/api.generated";
import { formatDateTime } from "@/utils/time";
import { queryFilter, useListQuery } from "@/components/list-query";
import { usePermissions } from "@/components/permissions";
import { PagePanel } from "@/components/page-panel";
import { useListPage } from "@/components/list-pagination";
import { ListToolbar } from "@/components/list-toolbar";
import { useState } from "react";
import { Link } from "react-router-dom";
import { Radar, Monitor, PlusIcon } from "lucide-react";
import { api } from "@/api/resources";
import { useList, useResource } from "@/api/events";
import { Button } from "@/components/ui/button";
import { Tabs, TabsContent } from "@/components/ui/tabs";
import { Badge } from "@/components/ui/badge";
import { SerialPort } from "../../components/serial-port";
import {
  DataTable,
  Row,
  Cell,
  ConfirmAction,
  SelectField,
  TextField,
} from "@/components/forms";
import { boardLabels, boardStatus } from "./board-status";
import { BoardActions } from "./BoardActions";
import { Discovery } from "./Discovery";
import { VirtualBoards } from "./VirtualBoards";

export default function Boards() {
  const { can } = usePermissions();
  const boards = useList("boards"),
    loaders = useList("loaders"),
    runtimes = useResource("runtimes") ?? {},
    virtual = useResource("virtual");
  const pendingRecovery = useList("power_actions").filter(
    (action) => action.recovery_required,
  );
  const [query, setQuery] = useListQuery();
  const view =
    queryFilter(
      query,
      "view",
      virtual?.enabled
        ? ["boards", "discovery", "virtual"]
        : ["boards", "discovery"],
    ) || "boards";
  const setView = (view: string) =>
    setQuery({ view: view === "boards" ? "" : view, status: "" });
  const status =
    view === "boards"
      ? queryFilter(query, "status", Object.keys(boardLabels))
      : "";
  const discoveryStatus =
    view === "discovery"
      ? queryFilter(query, "status", ["online", "offline", "conflict"])
      : "";
  const setStatus = (status: string) => setQuery({ status });
  const [search, setSearch] = useState("");
  const [type, setType] = useState(""),
    [tag, setTag] = useState("");
  const filtered = boards.filter(
    (b) =>
      (!search ||
        `${b.id} ${b.board_type} ${b.network_identity?.mac_address ?? ""}`
          .toLowerCase()
          .includes(search.toLowerCase())) &&
      (!type || b.board_type === type) &&
      (!tag || b.tags.some((t) => t.includes(tag))) &&
      (!status || boardStatus(b, runtimes[b.id]) === status),
  );
  const boardPage = useListPage(
    filtered,
    JSON.stringify([search, type, tag, status]),
  );
  return (
    <>
      <Tabs
        value={view}
        onValueChange={setView}
        className="workspace-tabs board-workspace"
      >
        <TabsContent value="boards" aria-label="设备列表">
          <PagePanel
            layoutKey="boards"
            table
            toolbar={
              <ListToolbar
                actions={
                  <>
                    <Button asChild permission="devices.manage">
                      <Link to="/boards/new">
                        <PlusIcon data-icon="inline-start" />
                        新建开发板
                      </Link>
                    </Button>
                    <Button
                      variant="outline"
                      onClick={() => setView("discovery")}
                    >
                      <Radar size={16} />
                      发现设备
                      {loaders.some((d) => !d.bound_board_id) && (
                        <Badge variant="secondary">
                          {loaders.filter((d) => !d.bound_board_id).length}
                        </Badge>
                      )}
                    </Button>
                    {virtual?.enabled && (
                      <Button
                        variant="outline"
                        onClick={() => setView("virtual")}
                      >
                        <Monitor size={16} />
                        虚拟设备
                      </Button>
                    )}
                  </>
                }
                count={`${filtered.length} 台`}
              >
                <TextField
                  label="搜索开发板"
                  value={search}
                  onValue={setSearch}
                  placeholder="搜索名称、板型或 MAC"
                />
                <SelectField
                  label="板型"
                  value={type}
                  onValue={setType}
                  options={[
                    { value: "", label: "全部板型" },
                    ...Array.from(new Set(boards.map((b) => b.board_type))).map(
                      (value) => ({ value, label: value }),
                    ),
                  ]}
                />
                <TextField
                  label="标签"
                  value={tag}
                  onValue={setTag}
                  placeholder="筛选标签"
                />
                <SelectField
                  label="状态"
                  value={status}
                  onValue={setStatus}
                  options={[
                    { value: "", label: "全部状态" },
                    ...Object.entries(boardLabels).map(([value, label]) => ({
                      value,
                      label,
                    })),
                  ]}
                />
                {(search || type || tag || status) && (
                  <Button
                    variant="ghost"
                    type="button"
                    onClick={() => {
                      setSearch("");
                      setType("");
                      setTag("");
                      setStatus("");
                    }}
                  >
                    清除筛选
                  </Button>
                )}
              </ListToolbar>
            }
            footer={boardPage.footer}
            scrollKey={boardPage.viewKey}
          >
            {pendingRecovery.map((action) => (
              <div
                key={action.id}
                className="flex flex-wrap items-center justify-between gap-2 rounded-md border p-3"
              >
                <div>
                  <strong>继电器待恢复</strong>
                  <p className="text-sm text-muted-foreground">
                    {action.relay_key?.value || action.id} · {action.message}
                  </p>
                </div>
                <ConfirmAction
                  label="释放触点并解除占用"
                  description="请先核对继电器接线和板卡状态，确认板卡可重新分配。此操作只释放触点。"
                  permission="devices.power"
                  disabled={action.state === "running"}
                  action={() => api.recoverPowerAction(action.id)}
                />
              </div>
            ))}
            <DataTable
              rowOffset={boardPage.rowOffset}
              headers={[
                "开发板",
                "状态",
                "通信端口",
                "控制端口",
                "启动方式",
                "创建 / 更新时间",
                "操作",
              ]}
              empty={!filtered.length}
            >
              {boardPage.rows.map((b) => (
                <Row key={b.id}>
                  <Cell>
                    {can("devices.manage") ? (
                      <Link
                        className="board-name"
                        to={`/boards/${encodeURIComponent(b.id)}`}
                      >
                        {b.id}
                      </Link>
                    ) : (
                      <span className="board-name">{b.id}</span>
                    )}
                    <small>
                      {b.board_type}
                      {b.tags.length ? ` · ${b.tags.join(" · ")}` : ""}
                    </small>
                  </Cell>
                  <Cell>
                    <BoardStatus
                      status={boardStatus(b, runtimes[b.id])}
                      runtime={runtimes[b.id]}
                    />
                  </Cell>
                  <Cell className="mono">
                    {b.boot.kind === "httpboot" ? (
                      "自动绑定"
                    ) : b.serial ? (
                      <SerialPort port={b.serial} />
                    ) : (
                      "无串口"
                    )}
                    <small>
                      {b.network_identity?.mac_address ?? "未绑定 MAC"}
                    </small>
                  </Cell>
                  <Cell className="mono">
                    {b.power_management.kind === "zhongsheng_relay" ? (
                      <>
                        <SerialPort port={b.power_management} relay />
                        <small>
                          中盛继电器 ·{" "}
                          {b.power_management.control?.mode ?? "switch"}
                          {b.power_management.control?.mode === "power_button"
                            ? " · 实际电源未知"
                            : ""}
                        </small>
                      </>
                    ) : b.power_management.kind === "qemu" ? (
                      <>
                        QEMU
                        <small>{b.power_management.virtual_device_id}</small>
                      </>
                    ) : b.power_management.kind === "manual" ? (
                      "手动供电"
                    ) : (
                      "Custom 命令"
                    )}
                  </Cell>
                  <Cell>
                    {b.boot.kind === "uboot"
                      ? "U-Boot"
                      : b.boot.kind === "pxe"
                        ? "PXE"
                        : "HTTP Boot"}
                  </Cell>
                  <Cell>
                    创建 {formatDateTime(b.created_at)}
                    <small>更新 {formatDateTime(b.updated_at)}</small>
                  </Cell>
                  <Cell>
                    <BoardActions b={b} runtime={runtimes[b.id]} />
                  </Cell>
                </Row>
              ))}
            </DataTable>
          </PagePanel>
        </TabsContent>
        <TabsContent value="discovery" aria-label="发现设备">
          <Discovery
            setView={setView}
            setStatus={setStatus}
            discoveryStatus={discoveryStatus}
          />
        </TabsContent>
        {virtual?.enabled && (
          <TabsContent value="virtual">
            <VirtualBoards setView={setView} />
          </TabsContent>
        )}
      </Tabs>
    </>
  );
}

function BoardStatus({
  status,
  runtime,
}: {
  status: keyof typeof boardLabels;
  runtime?: Runtime;
}) {
  const variant =
    status === "idle"
      ? "success"
      : status === "using" || status === "shared"
        ? "info"
        : status === "releasing" || status === "pending" || status === "unknown"
          ? "warning"
          : "destructive";
  return (
    <>
      <Badge variant={variant}>{boardLabels[status]}</Badge>
      {runtime?.persistence_error ? (
        <small className="text-destructive">{runtime.persistence_error}</small>
      ) : runtime?.persistence_pending && status !== "pending" ? (
        <div className="text-amber-700">{boardLabels.pending}</div>
      ) : null}
      {runtime?.last_release_error && (
        <small className="text-destructive">{runtime.last_release_error}</small>
      )}
    </>
  );
}
