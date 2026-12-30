import { RefreshCw } from "lucide-react";
import { admin, useConnection, useErrors, useResource } from "@/api/events";
import { useEdition } from "@/edition";
import { PagePanel } from "@/components/page-panel";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { date } from "./metrics";
import { Runtime } from "./Runtime";
import { Jobs } from "./Jobs";
import { Operations } from "./Operations";

export default function Overview({
  view = "runtime",
}: {
  view?: "runtime" | "jobs" | "operations";
}) {
  const data = useResource("dashboard"),
    connection = useConnection(),
    error = useErrors().dashboard,
    publicEdition = useEdition().enabled;
  return (
    <PagePanel
      className="dashboard-panel"
      footer={
        <div className="dashboard-footer">
          <span>
            {data
              ? `${data.operations.boards} 台开发板 · ${data.operations.board_count_available ?? "—"} 台可用 · ${data.operations.sessions} 个会话`
              : "正在同步…"}
          </span>
          <div className="dashboard-footer-status">
            <span
              className={`dashboard-connection ${connection}`}
              role="status"
            >
              <i />
              {connection === "connected"
                ? "实时已连接"
                : connection === "connecting"
                  ? "正在连接…"
                  : "连接中断"}
            </span>
            {connection !== "connected" && (
              <Button variant="outline" size="sm" onClick={admin.restart}>
                <RefreshCw size={15} />
                重连
              </Button>
            )}
            <span>
              采样时间{" "}
              {data?.runtime.sample.sampled_at
                ? date(data.runtime.sample.sampled_at)
                : "正在采集"}
            </span>
          </div>
        </div>
      }
    >
      {!data ? (
        <Skeleton className="h-64 w-full" />
      ) : (
        <div className="dashboard-content">
          {view === "runtime" ? (
            <Runtime data={data} connection={connection} error={error} />
          ) : view === "operations" ? (
            <Operations data={data} publicEdition={publicEdition} />
          ) : (
            <Jobs data={data} />
          )}
        </div>
      )}
    </PagePanel>
  );
}
