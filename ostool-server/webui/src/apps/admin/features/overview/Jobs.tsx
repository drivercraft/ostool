import { formatDateTime } from "@/utils/time";
import { Badge } from "@/components/ui/badge";
import { Activity, Cpu, Server, ShieldCheck } from "lucide-react";
import { Link } from "react-router-dom";
import { DataTable, Row, Cell } from "@/components/forms";
import type { DashboardInfo } from "@/types/api.generated";
import { date, DashboardHero, Metric } from "./metrics";

export function Jobs({ data }: { data: DashboardInfo }) {
  const { runtime, power_actions: power, ota_jobs: ota } = data;
  return (
    <>
      <DashboardHero
        eyebrow="调度与执行监控"
        title="后台任务"
        description="集中查看定时维护、电源操作和 OTA 升级的执行状态。"
        summary={[
          [
            "最近成功的维护任务",
            `${runtime.tasks.filter((task) => task.last_ok === true).length} / ${runtime.tasks.length}`,
          ],
          [
            "维护与电源执行中",
            runtime.tasks.filter((task) => task.state === "running").length +
              power.filter((task) => task.state === "running").length,
          ],
        ]}
      />
      <div className="dashboard-metrics">
        <Metric
          label="定时维护任务"
          value={runtime.tasks.length}
          detail="服务器实际注册任务"
          icon={<Activity />}
        />
        <Metric
          label="进行中的电源操作"
          value={power.filter((task) => task.state === "running").length}
          detail="异步电源执行"
          icon={<Cpu />}
        />
        <Metric
          label="活跃 OTA 任务"
          value={
            ota.filter(
              (job) =>
                !["succeeded", "rolled_back", "failed", "cancelled"].includes(
                  job.phase,
                ),
            ).length
          }
          detail="板卡固件升级"
          icon={<Server />}
        />
        <Metric
          label="任务异常"
          value={
            runtime.tasks.filter((task) => task.last_ok === false).length +
            power.filter((task) => task.state === "failed").length +
            ota.filter(
              (job) => job.phase === "failed" || job.phase === "rolled_back",
            ).length
          }
          detail="请结合操作记录排查"
          icon={<ShieldCheck />}
          tone="amber"
        />
      </div>
      <section className="dashboard-card dashboard-task-list">
        <header>
          <h2>维护任务</h2>
          <span>运行计划与最近执行结果</span>
        </header>
        <DataTable
          layout="table"
          headers={[
            "任务",
            "状态",
            "执行次数",
            "最近运行",
            "下一次运行",
            "耗时",
          ]}
          empty={!runtime.tasks.length}
        >
          {runtime.tasks.map((task) => (
            <Row key={task.id}>
              <Cell>
                <strong>{task.name}</strong>
                <small className="block">每 {task.interval_secs} 秒</small>
              </Cell>
              <Cell>
                <Badge
                  variant={
                    task.state === "running"
                      ? "info"
                      : task.last_ok === false
                        ? "destructive"
                        : "secondary"
                  }
                >
                  {task.state === "running"
                    ? "执行中"
                    : task.last_ok === false
                      ? "最近执行失败"
                      : "等待下次运行"}
                </Badge>
              </Cell>
              <Cell>{task.runs}</Cell>
              <Cell>{date(task.last_run)}</Cell>
              <Cell>{date(task.next_run)}</Cell>
              <Cell>
                {task.last_duration_ms == null
                  ? "—"
                  : `${task.last_duration_ms} ms`}
              </Cell>
            </Row>
          ))}
        </DataTable>
      </section>
      <section className="dashboard-card dashboard-task-list">
        <header>
          <h2>电源操作</h2>
          <span>当前进程内的异步任务</span>
        </header>
        <DataTable
          layout="table"
          headers={["操作 ID", "动作", "结果", "说明", "操作时间"]}
          empty={!power.length}
        >
          {power.map((task) => (
            <Row key={task.id}>
              <Cell>{task.id}</Cell>
              <Cell>{task.action === "on" ? "上电" : "下电"}</Cell>
              <Cell>
                <Badge
                  variant={
                    task.state === "succeeded"
                      ? "success"
                      : task.state === "failed"
                        ? "destructive"
                        : "info"
                  }
                >
                  {{ running: "执行中", succeeded: "已完成", failed: "失败" }[
                    task.state
                  ] ?? task.state}
                </Badge>
              </Cell>
              <Cell>{task.message ?? "—"}</Cell>
              <Cell>{formatDateTime(task.created_at)}</Cell>
            </Row>
          ))}
        </DataTable>
      </section>
      <section className="dashboard-card dashboard-task-list">
        <header>
          <h2>OTA 升级</h2>
          <span>持久化任务</span>
        </header>
        <DataTable
          layout="table"
          headers={["开发板", "阶段", "镜像版本", "投递次数", "创建时间"]}
          empty={!ota.length}
        >
          {ota.map((job) => (
            <Row key={job.update_id}>
              <Cell>
                <Link to={`/boards/${encodeURIComponent(job.board_id)}`}>
                  {job.board_id}
                </Link>
              </Cell>
              <Cell>
                <Badge
                  variant={
                    job.phase === "succeeded"
                      ? "success"
                      : job.phase === "failed" || job.phase === "rolled_back"
                        ? "destructive"
                        : job.phase === "cancelled"
                          ? "secondary"
                          : "warning"
                  }
                >
                  {{
                    queued: "待投递",
                    downloading: "下载中",
                    staged: "待应用",
                    confirming: "确认中",
                    succeeded: "已完成",
                    rolled_back: "已回滚",
                    failed: "失败",
                    cancelled: "已取消",
                  }[job.phase] ?? job.phase}
                </Badge>
              </Cell>
              <Cell>{job.image.version || job.image.sha256.slice(0, 12)}</Cell>
              <Cell>{job.delivery_attempts}</Cell>
              <Cell>{formatDateTime(job.created_at)}</Cell>
            </Row>
          ))}
        </DataTable>
      </section>
    </>
  );
}
