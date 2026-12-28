import {
  Activity,
  ArrowRight,
  Cpu,
  Database,
  HardDrive,
  MemoryStick,
  ShieldCheck,
} from "lucide-react";
import { Link } from "react-router-dom";
import { type Connection } from "@/api/events";
import type { DashboardInfo } from "@/types/api.generated";
import {
  bytes,
  date,
  duration,
  DashboardHero,
  Metric,
  Gauge,
  Facts,
  Trend,
} from "./metrics";

export function Runtime({
  data,
  connection,
  error,
}: {
  data: DashboardInfo;
  connection: Connection;
  error?: string;
}) {
  const { runtime, audit } = data,
    sample = runtime.sample;
  const synchronized = connection === "connected" && !error;
  const healthy = synchronized && sample.database_ok;
  const status =
    connection === "connecting"
      ? "正在连接服务器"
      : connection === "reconnecting"
        ? "连接中断，正在重连"
        : error
          ? "运行状态同步异常"
          : healthy
            ? "服务运行正常"
            : "服务依赖状态待确认";
  return (
    <>
      <DashboardHero
        eyebrow="服务器监控"
        title="运行状态"
        description={
          <>
            {sample.hostname || "ostool-server"} · {runtime.platform} /{" "}
            {runtime.arch} · v{runtime.version} · PID {runtime.pid}
          </>
        }
        status={
          <span
            className={`dashboard-health ${healthy ? "healthy" : "warning"}`}
            role="status"
          >
            <i />
            {status}
          </span>
        }
        summary={[
          ["持续运行", duration(runtime.uptime_secs)],
          ["HTTP 请求", runtime.http.requests],
        ]}
      />
      <div className="dashboard-metrics">
        <Metric
          label="持续运行"
          value={duration(runtime.uptime_secs)}
          detail={`启动于 ${date(runtime.started_at)}`}
          icon={<Activity />}
        />
        <Metric
          label="宿主 CPU"
          value={
            sample.cpu_percent == null
              ? "采集中"
              : `${sample.cpu_percent.toFixed(1)}%`
          }
          detail={
            <>
              <Gauge value={sample.cpu_percent} />
              {runtime.logical_cpus ?? "—"} 个可用逻辑 CPU
            </>
          }
          icon={<Cpu />}
        />
        <Metric
          label="宿主内存"
          value={
            sample.memory_total == null
              ? "不可用"
              : bytes(
                  sample.memory_total -
                    (sample.memory_available ?? sample.memory_total),
                )
          }
          detail={
            <>
              <Gauge
                value={
                  sample.memory_total
                    ? (100 *
                        (sample.memory_total -
                          (sample.memory_available ?? sample.memory_total))) /
                      sample.memory_total
                    : null
                }
              />
              总计 {bytes(sample.memory_total)}
            </>
          }
          icon={<MemoryStick />}
          tone="violet"
        />
        <Metric
          label="数据目录可用空间"
          value={bytes(sample.disk_available)}
          detail={`磁盘总计 ${bytes(sample.disk_total)}`}
          icon={<HardDrive />}
          tone="green"
        />
      </div>
      <div className="dashboard-columns">
        <section className="dashboard-card">
          <header>
            <h2>资源使用趋势</h2>
            <span>宿主 CPU / 内存</span>
          </header>
          <Trend
            history={runtime.history}
            fields={["cpu_percent", "memory_percent"]}
            labels={["CPU", "内存"]}
            percent
            format={(value) => `${value.toFixed(1)}%`}
          />
        </section>
        <section className="dashboard-card">
          <header>
            <h2>网络流量</h2>
            <span>{sample.interface || "未选择网卡"}</span>
          </header>
          <Trend
            history={runtime.history}
            fields={["rx", "tx"]}
            labels={["接收", "发送"]}
            format={(value) => `${bytes(value)}/s`}
          />
        </section>
      </div>
      <div className="dashboard-columns">
        <section className="dashboard-card">
          <header>
            <h2>服务运行状态</h2>
            <Database size={16} />
          </header>
          <Facts
            items={[
              [
                "实时连接",
                <span className={synchronized ? "status-good" : "status-bad"}>
                  {connection === "connected"
                    ? error
                      ? "运行状态同步异常"
                      : "连接正常"
                    : connection === "connecting"
                      ? "正在连接"
                      : "连接中断，自动重连中"}
                </span>,
              ],
              [
                sample.database_backend ?? "数据库",
                <span
                  className={
                    synchronized && sample.database_ok
                      ? "status-good"
                      : "status-bad"
                  }
                >
                  {!synchronized
                    ? "待重新确认"
                    : sample.database_ok
                      ? "连接正常"
                      : "未连接 / 采样中"}
                </span>,
              ],
              [
                "数据库响应",
                synchronized && sample.database_ok
                  ? `${sample.database_latency_ms} ms`
                  : "—",
              ],
              [
                "连接池",
                `${sample.pool_size ?? "—"} 个连接 · ${sample.pool_idle ?? "—"} 个空闲`,
              ],
              ["进程内存 RSS", bytes(sample.process_rss)],
              ["SSE 连接", runtime.http.sse_connections],
              ["平均请求耗时", `${runtime.http.mean_latency_ms.toFixed(1)} ms`],
            ]}
          />
        </section>
        <section className="dashboard-card">
          <header>
            <h2>请求与审计</h2>
            <ShieldCheck size={16} />
          </header>
          <Facts
            items={[
              ["HTTP 请求", runtime.http.requests],
              ["请求错误", runtime.http.errors],
              ["正在处理", runtime.http.inflight],
              [
                "审计写入",
                <span
                  className={
                    synchronized && audit.healthy ? "status-good" : "status-bad"
                  }
                >
                  {!synchronized
                    ? "待重新确认"
                    : audit.healthy
                      ? "正常"
                      : "待确认 / 写入异常"}
                </span>,
              ],
              ["累计写入失败", audit.write_failures],
              [
                "保留策略",
                data.audit_retention_days
                  ? `${data.audit_retention_days} 天`
                  : "保留全部",
              ],
            ]}
          />
          <Link className="dashboard-card-link" to="/audits">
            查看审计日志 <ArrowRight size={14} />
          </Link>
        </section>
      </div>
    </>
  );
}
