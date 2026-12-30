import { MessageToast } from "@/components/message-toast";
import {
  Activity,
  ArrowRight,
  CalendarClock,
  CircuitBoard,
  Network,
  Server,
  Users,
} from "lucide-react";
import { Link } from "react-router-dom";
import type { DashboardInfo } from "@/types/api.generated";
import { DashboardHero, Metric, Facts } from "./metrics";

export function Operations({
  data,
  publicEdition,
}: {
  data: DashboardInfo;
  publicEdition: boolean;
}) {
  const operations = data.operations;
  return (
    <>
      <DashboardHero
        eyebrow="设备与使用情况"
        title="运营状态"
        description={
          publicEdition
            ? "集中查看设备供给、会话占用、用户与租赁情况。"
            : "集中查看设备供给、会话占用和近期操作情况。"
        }
        summary={[
          [
            "可用开发板",
            `${operations.board_count_available ?? "—"} / ${operations.boards}`,
          ],
          ["活跃会话", operations.sessions],
        ]}
      />
      <div className="dashboard-metrics">
        <Metric
          label="开发板总数"
          value={operations.boards}
          detail={`${operations.board_states.disabled ?? 0} 台已禁用`}
          icon={<CircuitBoard />}
          href="/boards"
        />
        <Metric
          label="可用开发板"
          value={operations.board_count_available ?? "—"}
          detail={`${operations.board_states.using ?? 0} 台使用中`}
          icon={<Activity />}
          href="/boards"
          tone="green"
        />
        <Metric
          label="活跃会话"
          value={operations.sessions}
          detail="实时硬件占用"
          icon={<Network />}
          href="/sessions"
          tone="violet"
        />
        <Metric
          label="在线发现设备"
          value={operations.online_devices}
          detail={`${operations.conflicting_devices} 台冲突 · ${operations.devices} 台已发现`}
          icon={<Server />}
          href="/boards?view=discovery&status=online"
        />
      </div>
      {publicEdition && (
        <div className="dashboard-metrics">
          <Metric
            label="注册用户"
            value={operations.users ?? "—"}
            detail={`${operations.enabled_users ?? "—"} 位已启用`}
            icon={<Users />}
            href="/users"
          />
          <Metric
            label="使用期内租赁"
            value={operations.active_rentals ?? "—"}
            detail={`${operations.scheduled_rentals ?? "—"} 条即将开始`}
            icon={<CalendarClock />}
            href="/rentals?status=active"
            tone="green"
          />
          <Metric
            label="待审核申请"
            value={operations.pending_requests ?? "—"}
            detail="需要管理员审核"
            icon={<CalendarClock />}
            href="/rental-requests?status=pending"
            tone="amber"
          />
          <Metric
            label="已取消租赁"
            value={operations.cancelled_rentals ?? "—"}
            detail="历史记录保留"
            icon={<CalendarClock />}
            href="/rentals?status=cancelled"
            tone="violet"
          />
        </div>
      )}
      {operations.database_available === false && (
        <MessageToast
          kind="error"
          message="运营统计暂时无法连接数据库，实时板卡状态仍会保留。"
        />
      )}
      <div className="dashboard-columns">
        <section className="dashboard-card">
          <header>
            <h2>开发板租约分布</h2>
            <Link to="/boards">查看开发板 →</Link>
          </header>
          <p className="text-sm text-muted-foreground">
            无租约的开发板仍可能受共享资源占用、DTB 禁用或会话记录待同步影响。
          </p>
          <div className="dashboard-breakdown">
            {[
              ["idle", "无租约"],
              ["using", "使用中"],
              ["releasing", "释放中"],
              ["error", "释放失败"],
              ["disabled", "已禁用"],
            ].map(([key, label]) => (
              <div key={key}>
                <span>{label}</span>
                <i>
                  <b
                    className={`board-state-${key}`}
                    style={{
                      width: `${(100 * (operations.board_states[key] ?? 0)) / Math.max(1, operations.boards)}%`,
                    }}
                  />
                </i>
                <strong>{operations.board_states[key] ?? 0}</strong>
              </div>
            ))}
          </div>
        </section>
        <section className="dashboard-card">
          <header>
            <h2>近期运营活动</h2>
            <span>最近 24 小时</span>
          </header>
          <Facts
            items={[
              ["审计记录", operations.recent_audits ?? "—"],
              ["失败 / 拒绝", operations.recent_failures ?? "—"],
              ["DTB 文件", operations.dtbs ?? "—"],
              [
                "活跃 OTA 任务",
                data.ota_jobs.filter(
                  (job) =>
                    ![
                      "succeeded",
                      "rolled_back",
                      "failed",
                      "cancelled",
                    ].includes(job.phase),
                ).length,
              ],
            ]}
          />
          <Link className="dashboard-card-link" to="/audits">
            查看操作记录 <ArrowRight size={14} />
          </Link>
        </section>
      </div>
    </>
  );
}
