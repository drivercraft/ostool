import { DeleteBoardAction } from "../components/delete-board-action";
import { formatDateTime } from "@/utils/time";
import { Copy, Terminal, Calendar, FileText } from "lucide-react";
import { ListActions } from "@/components/list-actions";
import { queryFilter, useListQuery } from "@/components/list-query";
import { usePermissions } from "@/components/permissions";
import {
  Pencil as ActionEdit,
  Trash2 as ActionDelete,
  Plus as ActionCreate,
} from "lucide-react";
import { RowAction } from "@/components/row-action";
import { EnableAction } from "@/components/enable-action";
import { ForceReleaseAction } from "@/components/force-release-action";
import { PagePanel } from "@/components/page-panel";
import { useListPage } from "@/components/list-pagination";
import { ListToolbar } from "@/components/list-toolbar";
import { useState } from "react";
import { Link, useNavigate } from "react-router-dom";
import { ArrowLeft, Radar, Monitor, PlusIcon } from "lucide-react";
import { api, ApiRequestError } from "@/api/client";
import { admin, useList, useResource } from "@/api/events";
import { Button } from "@/components/ui/button";
import { Tabs, TabsContent } from "@/components/ui/tabs";
import { Badge } from "@/components/ui/badge";
import { SerialPort } from "../components/serial-port";
import {
  DataTable,
  Row,
  Cell,
  ConfirmAction,
  SelectField,
  TextField,
  useAction,
} from "@/components/forms";
const boardLabels: Record<string, string> = {
  idle: "空闲",
  using: "使用中",
  releasing: "释放中",
  error: "恢复或释放失败",
  disabled: "已禁用",
  dtb_disabled: "DTB 已禁用",
  dtb_unknown: "DTB 状态未知",
};
export default function Boards() {
  const { can } = usePermissions();
  const navigate = useNavigate();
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
  const [virtualMac, setVirtualMac] = useState("");
  const [discoverySearch, setDiscoverySearch] = useState("");
  const [virtualSearch, setVirtualSearch] = useState("");
  const filteredLoaders = loaders.filter(
    (d) =>
      `${d.mac_address} ${d.ip_address} ${d.hardware.product ?? ""}`
        .toLowerCase()
        .includes(discoverySearch.toLowerCase()) &&
      (!discoveryStatus ||
        (discoveryStatus === "online"
          ? d.online
          : discoveryStatus === "offline"
            ? !d.online
            : d.conflict)),
  );
  const filteredVirtual =
    virtual?.devices.filter((d) =>
      `${d.id} ${d.mac_address} ${d.tap}`
        .toLowerCase()
        .includes(virtualSearch.toLowerCase()),
    ) ?? [];
  const task = useAction();
  function boardStatus(b: (typeof boards)[number]) {
    if (b.disabled) return "disabled";
    const state = runtimes[b.id]?.lease_state ?? "idle";
    if (state !== "idle") return state;
    if (b.dtb_disabled === null) return "dtb_unknown";
    return b.dtb_disabled ? "dtb_disabled" : "idle";
  }
  const filtered = boards.filter(
    (b) =>
      (!search ||
        `${b.id} ${b.board_type} ${b.network_identity?.mac_address ?? ""}`
          .toLowerCase()
          .includes(search.toLowerCase())) &&
      (!type || b.board_type === type) &&
      (!tag || b.tags.some((t) => t.includes(tag))) &&
      (!status || boardStatus(b) === status),
  );
  const boardPage = useListPage(
    filtered,
    JSON.stringify([search, type, tag, status]),
  );
  const discoveryPage = useListPage(
    filteredLoaders,
    JSON.stringify([discoverySearch, discoveryStatus]),
  );
  const virtualPage = useListPage(filteredVirtual, virtualSearch);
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
                    <BoardStatus status={boardStatus(b)} />
                    {runtimes[b.id]?.persistence_error ? (
                      <small className="text-destructive">
                        {runtimes[b.id].persistence_error}
                      </small>
                    ) : runtimes[b.id]?.persistence_pending ? (
                      <div className="text-amber-700">会话记录待同步</div>
                    ) : null}
                    {runtimes[b.id]?.last_release_error && (
                      <small className="text-destructive">
                        {runtimes[b.id].last_release_error}
                      </small>
                    )}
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
                    <ListActions
                      edit={
                        <RowAction
                          key="修改"
                          label="修改"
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
                          disabled={
                            !!runtimes[b.id] &&
                            runtimes[b.id].lease_state !== "idle"
                          }
                          action={(enabled) =>
                            api.setBoardDisabled(b.id, !enabled)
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
                        busy={
                          !!runtimes[b.id] &&
                          runtimes[b.id].lease_state !== "idle"
                        }
                      />
                      {admin.capabilities.force_end &&
                        runtimes[b.id]?.active_session_id && (
                          <ForceReleaseAction
                            key="force-release"
                            sessionId={runtimes[b.id].active_session_id!}
                            boardId={b.id}
                          />
                        )}
                    </ListActions>
                  </Cell>
                </Row>
              ))}
            </DataTable>
          </PagePanel>
        </TabsContent>
        <TabsContent value="discovery" aria-label="发现设备">
          <PagePanel
            layoutKey="discovery"
            table
            toolbar={
              <ListToolbar
                actions={
                  <>
                    <Button variant="outline" onClick={() => setView("boards")}>
                      <ArrowLeft size={16} />
                      设备列表
                    </Button>
                    <Button asChild variant="outline">
                      <Link to="/boards/new">新建开发板</Link>
                    </Button>
                  </>
                }
                count={`${filteredLoaders.length} 台`}
              >
                <TextField
                  label="搜索发现设备"
                  value={discoverySearch}
                  onValue={setDiscoverySearch}
                  placeholder="MAC、IP 或硬件"
                />
                <SelectField
                  label="发现设备状态"
                  value={discoveryStatus}
                  onValue={setStatus}
                  options={[
                    { value: "", label: "全部状态" },
                    { value: "online", label: "在线" },
                    { value: "offline", label: "离线" },
                    { value: "conflict", label: "MAC 冲突" },
                  ]}
                />
              </ListToolbar>
            }
            footer={discoveryPage.footer}
            scrollKey={discoveryPage.viewKey}
          >
            <DataTable
              rowOffset={discoveryPage.rowOffset}
              headers={[
                "MAC / IP",
                "硬件",
                "架构 / Loader",
                "状态",
                "最后上报时间",
                "操作",
              ]}
              empty={!filteredLoaders.length}
            >
              {discoveryPage.rows.map((d) => (
                <Row key={d.mac_address}>
                  <Cell className="mono">
                    {d.mac_address}
                    <small>{d.ip_address}</small>
                  </Cell>
                  <Cell>
                    {[d.hardware.manufacturer, d.hardware.product]
                      .filter(Boolean)
                      .join(" / ") || "—"}
                    <small>
                      {[d.hardware.version, d.hardware.serial]
                        .filter(Boolean)
                        .join(" · ")}
                    </small>
                  </Cell>
                  <Cell>
                    {d.arch}
                    <small>{d.loader_version}</small>
                  </Cell>
                  <Cell>
                    <Badge
                      variant={
                        d.conflict
                          ? "destructive"
                          : d.online
                            ? "success"
                            : "destructive"
                      }
                    >
                      {d.conflict ? "MAC 冲突" : d.online ? "在线" : "离线"}
                    </Badge>
                    <small>
                      {d.bound_board_id
                        ? `已绑定 ${d.bound_board_id}`
                        : "未绑定"}
                    </small>
                  </Cell>
                  <Cell>{formatDateTime(d.last_seen_at)}</Cell>
                  <Cell>
                    <ListActions
                      primary={[
                        d.bound_board_id ? (
                          <RowAction
                            key="修改"
                            label="修改"
                            icon={ActionEdit}
                            permission="devices.manage"
                            to={`/boards/${encodeURIComponent(d.bound_board_id)}`}
                          />
                        ) : (
                          <RowAction
                            key="创建配置"
                            label="创建配置"
                            icon={ActionCreate}
                            permission="devices.manage"
                            disabled={d.conflict}
                            to={`/boards/new?mac=${encodeURIComponent(d.mac_address)}`}
                          />
                        ),
                      ]}
                    />
                  </Cell>
                </Row>
              ))}
            </DataTable>
          </PagePanel>
        </TabsContent>
        {virtual?.enabled && (
          <TabsContent value="virtual">
            <PagePanel
              layoutKey="virtual"
              table
              toolbar={
                <ListToolbar
                  actions={
                    <>
                      <Button
                        variant="outline"
                        onClick={() => setView("boards")}
                      >
                        <ArrowLeft size={16} />
                        设备列表
                      </Button>
                      <Button
                        disabled={task.pending}
                        onClick={() =>
                          void task.run(
                            () => api.createVirtualDevice(virtualMac),
                            "已启动虚拟设备，等待真实网络发现",
                          )
                        }
                      >
                        启动虚拟设备
                      </Button>
                      <TextField
                        label="MAC 地址（可选）"
                        value={virtualMac}
                        onValue={setVirtualMac}
                        placeholder="留空自动生成"
                      />
                    </>
                  }
                  count={`${filteredVirtual.length} 台`}
                >
                  <TextField
                    label="搜索虚拟设备"
                    value={virtualSearch}
                    onValue={setVirtualSearch}
                    placeholder="名称、MAC 或 TAP"
                  />
                </ListToolbar>
              }
              footer={virtualPage.footer}
              scrollKey={virtualPage.viewKey}
            >
              <DataTable
                rowOffset={virtualPage.rowOffset}
                headers={[
                  "设备",
                  "MAC / TAP",
                  "电源 / 串口",
                  "创建时间",
                  "操作",
                ]}
                empty={!filteredVirtual.length}
              >
                {virtualPage.rows.map((d) => (
                  <Row key={d.id}>
                    <Cell className="mono">
                      {d.id}
                      <small>代次 {d.generation}</small>
                    </Cell>
                    <Cell>
                      {d.mac_address}
                      <small>{d.tap}</small>
                    </Cell>
                    <Cell>
                      {d.powered ? "运行中" : "已停止"}
                      <small>
                        {d.serial_connected ? "串口已连接" : "串口未连接"}
                      </small>
                    </Cell>
                    <Cell>{formatDateTime(d.created_at)}</Cell>
                    <Cell>
                      <ListActions
                        primary={[
                          <ConfirmAction
                            permission="devices.manage"
                            icon={ActionDelete}
                            label="清理"
                            description="停止并清理这个未绑定的虚拟设备？"
                            action={() => api.deleteVirtualDevice(d.id)}
                            disabled={boards.some(
                              (b) =>
                                b.power_management.kind === "qemu" &&
                                b.power_management.virtual_device_id === d.id,
                            )}
                          />,
                        ]}
                      />
                    </Cell>
                  </Row>
                ))}
              </DataTable>
            </PagePanel>
          </TabsContent>
        )}
      </Tabs>
    </>
  );
}

function BoardStatus({ status }: { status: string }) {
  const variant =
    status === "idle"
      ? "success"
      : status === "using"
        ? "info"
        : status === "releasing"
          ? "warning"
          : "destructive";
  return <Badge variant={variant}>{boardLabels[status]}</Badge>;
}
