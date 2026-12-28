import { formatDateTime } from "@/utils/time";
import { ListActions } from "@/components/list-actions";
import { Trash2 as ActionDelete } from "lucide-react";
import { PagePanel } from "@/components/page-panel";
import { useListPage } from "@/components/list-pagination";
import { ListToolbar } from "@/components/list-toolbar";
import { useState } from "react";
import { ArrowLeft } from "lucide-react";
import { api } from "@/api/resources";
import { useList, useResource } from "@/api/events";
import { Button } from "@/components/ui/button";
import {
  DataTable,
  Row,
  Cell,
  ConfirmAction,
  TextField,
  useAction,
} from "@/components/forms";

export function VirtualBoards({ setView }: { setView: (v: string) => void }) {
  const boards = useList("boards"),
    virtual = useResource("virtual");
  const [virtualMac, setVirtualMac] = useState("");
  const [virtualSearch, setVirtualSearch] = useState("");
  const filteredVirtual =
    virtual?.devices.filter((d) =>
      `${d.id} ${d.mac_address} ${d.tap}`
        .toLowerCase()
        .includes(virtualSearch.toLowerCase()),
    ) ?? [];
  const task = useAction();
  const virtualPage = useListPage(filteredVirtual, virtualSearch);
  return (
    <PagePanel
      layoutKey="virtual"
      table
      toolbar={
        <ListToolbar
          actions={
            <>
              <Button variant="outline" onClick={() => setView("boards")}>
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
        headers={["设备", "MAC / TAP", "电源 / 串口", "创建时间", "操作"]}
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
              <small>{d.serial_connected ? "串口已连接" : "串口未连接"}</small>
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
  );
}
