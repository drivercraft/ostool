import { formatDateTime } from "@/utils/time";
import { ArrowRight } from "lucide-react";
import { Link } from "react-router-dom";
import type { DashboardInfo } from "@/types/api.generated";

export const bytes = (value: number | null | undefined) => {
  if (value == null) return "不可用";
  if (value < 1024) return `${value.toFixed(0)} B`;
  const index = Math.min(3, Math.floor(Math.log(value) / Math.log(1024)));
  return `${(value / 1024 ** index).toFixed(1)} ${["B", "KiB", "MiB", "GiB"][index]}`;
};
export const date = (value: string | null | undefined) =>
  value ? formatDateTime(value) : "尚未执行";
export const duration = (seconds: number) =>
  `${Math.floor(seconds / 86400)} 天 ${Math.floor((seconds % 86400) / 3600)} 小时 ${Math.floor((seconds % 3600) / 60)} 分`;
export function DashboardHero({
  eyebrow,
  title,
  description,
  status,
  summary,
}: {
  eyebrow: string;
  title: string;
  description: React.ReactNode;
  status?: React.ReactNode;
  summary: [string, React.ReactNode][];
}) {
  return (
    <section className="dashboard-hero" aria-label={`${title}汇总`}>
      <div className="dashboard-hero-copy">
        <span className="dashboard-eyebrow">{eyebrow}</span>
        <div className="dashboard-hero-title">
          <h1>{title}</h1>
          {status}
        </div>
        <p>{description}</p>
      </div>
      <dl className="dashboard-hero-summary">
        {summary.map(([label, value]) => (
          <div key={label}>
            <dt>{label}</dt>
            <dd>{value}</dd>
          </div>
        ))}
      </dl>
    </section>
  );
}
export function Metric({
  label,
  value,
  detail,
  icon,
  href,
  tone = "blue",
}: {
  label: string;
  value: React.ReactNode;
  detail?: React.ReactNode;
  icon: React.ReactNode;
  href?: string;
  tone?: string;
}) {
  const content = (
    <>
      <div className="dashboard-metric-head">
        <span className={`dashboard-metric-icon ${tone}`}>{icon}</span>
        <span>{label}</span>
        {href && <ArrowRight size={14} />}
      </div>
      <strong>{value}</strong>
      <small>{detail}</small>
    </>
  );
  return href ? (
    <Link to={href} className={`dashboard-metric ${tone}`}>
      {content}
    </Link>
  ) : (
    <article className={`dashboard-metric ${tone}`}>{content}</article>
  );
}
export function Gauge({ value }: { value: number | null | undefined }) {
  return (
    <div className="dashboard-gauge">
      <i style={{ width: `${Math.max(0, Math.min(100, value ?? 0))}%` }} />
    </div>
  );
}
export function Facts({ items }: { items: [string, React.ReactNode][] }) {
  return (
    <dl className="dashboard-facts">
      {items.map(([label, value]) => (
        <div key={label}>
          <dt>{label}</dt>
          <dd>{value}</dd>
        </div>
      ))}
    </dl>
  );
}
export function Trend({
  history,
  fields,
  labels,
  format,
  percent = false,
}: {
  history: DashboardInfo["runtime"]["history"];
  fields: ("cpu_percent" | "memory_percent" | "rx" | "tx")[];
  labels: string[];
  format: (value: number) => string;
  percent?: boolean;
}) {
  const values = history.flatMap((point) =>
      fields
        .map((field) => point[field])
        .filter((value): value is number => value != null),
    ),
    max = percent ? 100 : Math.max(1, ...values);
  return (
    <div className="dashboard-trend">
      <div className="trend-legend">
        {labels.map((label, index) => (
          <span key={label}>
            <i className={`series-${index}`} />
            {label}
          </span>
        ))}
        <small>{percent ? "0–100%" : `峰值 ${format(max)}`}</small>
      </div>
      {values.length < 2 ? (
        <div className="dashboard-empty-chart">正在采集真实运行数据…</div>
      ) : (
        <svg
          viewBox="0 0 600 140"
          role="img"
          aria-label={labels.join("与") + "趋势"}
        >
          {[0, 35, 70, 105, 140].map((y) => (
            <line key={y} x1="0" x2="600" y1={y} y2={y} />
          ))}
          {fields.map((field, series) => {
            let open = false;
            const path = history
              .map((point, index) => {
                const value = point[field];
                if (value == null) {
                  open = false;
                  return "";
                }
                const command = open ? "L" : "M";
                open = true;
                return `${command}${(index * 600) / Math.max(1, history.length - 1)},${140 - (value / max) * 130}`;
              })
              .join(" ");
            return (
              <g key={field}>
                <path className={`series-${series}`} d={path} />
                {history.map((point, index) =>
                  point[field] == null ? null : (
                    <circle
                      key={point.at}
                      className={`series-${series}`}
                      cx={(index * 600) / Math.max(1, history.length - 1)}
                      cy={140 - ((point[field] ?? 0) / max) * 130}
                      r="3"
                    >
                      <title>
                        {date(point.at)} · {labels[series]}{" "}
                        {format(point[field]!)}
                      </title>
                    </circle>
                  ),
                )}
              </g>
            );
          })}
        </svg>
      )}
      <div className="trend-range">
        <span>
          {history[0]
            ? new Date(history[0].at).toLocaleTimeString("zh-CN")
            : "—"}
        </span>
        <span>最近 {history.length} 次采样</span>
        <span>
          {history.at(-1)
            ? new Date(history.at(-1)!.at).toLocaleTimeString("zh-CN")
            : "—"}
        </span>
      </div>
    </div>
  );
}
