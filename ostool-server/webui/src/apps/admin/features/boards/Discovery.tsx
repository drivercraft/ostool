import { formatDateTime } from "@/utils/time";
import { ListActions } from "@/components/list-actions";
import { Pencil as ActionEdit, Plus as ActionCreate } from "lucide-react";
import { RowAction } from "@/components/row-action";
import { PagePanel } from "@/components/page-panel";
import { useListPage } from "@/components/list-pagination";
import { ListToolbar } from "@/components/list-toolbar";
import { useState } from "react";
import { Link } from "react-router-dom";
import { ArrowLeft } from "lucide-react";
import { useList } from "@/api/events";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import {
  DataTable,
  Row,
  Cell,
  SelectField,
  TextField,
} from "@/components/forms";

export function Discovery({
  setView,
  setStatus,
  discoveryStatus,
}: {
  setView: (v: string) => void;
  setStatus: (v: string) => void;
  discoveryStatus: string;
}) {
  const loaders = useList("loaders");
  const [discoverySearch, setDiscoverySearch] = useState("");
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
  const discoveryPage = useListPage(
    filteredLoaders,
    JSON.stringify([discoverySearch, discoveryStatus]),
  );
  return (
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
                {d.bound_board_id ? `已绑定 ${d.bound_board_id}` : "未绑定"}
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
  );
}
