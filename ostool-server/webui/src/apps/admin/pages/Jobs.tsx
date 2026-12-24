import { formatDateTime } from "@/utils/time";
import {
  memo,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type ComponentProps,
} from "react";
import { Link, useParams } from "react-router-dom";
import { toast } from "sonner";
import { ArrowLeft, CircleStop, Copy, Download, Terminal } from "lucide-react";
import { api } from "@/api/client";
import { admin, useErrors, useResource, type Resources } from "@/api/events";
import {
  Cell,
  ConfirmAction,
  DataTable,
  Notice,
  Row,
  SelectField,
  TextField,
} from "@/components/forms";
import { ListActions } from "@/components/list-actions";
import { useListPage } from "@/components/list-pagination";
import { ListToolbar } from "@/components/list-toolbar";
import { PagePanel } from "@/components/page-panel";
import { RowAction } from "@/components/row-action";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { Switch } from "@/components/ui/switch";
import { JobLog, type LogBlock } from "../job-log";

type Job = Resources["jobs"][number];
const kinds: Record<string, string> = {
  uboot: "U-Boot",
  console: "串口控制台",
  qemu: "QEMU",
  interactive: "交互会话",
  axloader: "axloader",
};
const phases: Record<
  string,
  { label: string; variant: ComponentProps<typeof Badge>["variant"] }
> = {
  queued: { label: "排队中", variant: "secondary" },
  running: { label: "运行中", variant: "info" },
  canceling: { label: "取消中", variant: "warning" },
  succeeded: { label: "成功", variant: "success" },
  failed: { label: "失败", variant: "destructive" },
  canceled: { label: "已取消", variant: "secondary" },
  timed_out: { label: "已超时", variant: "destructive" },
};

function JobStatus({ job }: { job: Job }) {
  const phase = phases[job.phase];
  return (
    <>
      <Badge
        variant={
          job.cleanup_error ? "destructive" : (phase?.variant ?? "secondary")
        }
      >
        {phase?.label ?? job.phase}
      </Badge>
      {job.error && <small className="text-destructive">{job.error}</small>}
      {job.cleanup_error && (
        <small className="text-destructive">
          清理失败：{job.cleanup_error}
        </small>
      )}
    </>
  );
}

function CancelJob({ job, compact = false }: { job: Job; compact?: boolean }) {
  useEffect(() => {
    if (job.phase !== "canceling") return;
    const timers = [250, 750, 1500, 3000].map((delay) =>
      setTimeout(() => admin.refresh(["live"]), delay),
    );
    return () => timers.forEach(clearTimeout);
  }, [job.phase]);
  if (job.phase !== "running" && job.phase !== "queued") return null;
  return (
    <ConfirmAction
      permission="sessions.manage"
      icon={compact ? CircleStop : undefined}
      label="取消任务"
      description={`取消 ${kinds[job.kind] ?? job.kind} 任务 ${job.id}？发出取消请求后，请等待任务结束。`}
      action={() => api.cancelJob(job.id)}
    />
  );
}

export default function Jobs() {
  const { jobId } = useParams();
  const jobs = useResource("jobs");
  const errors = useErrors();
  const [search, setSearch] = useState("");
  const [phase, setPhase] = useState("");
  const query = search.trim().toLowerCase();
  const filtered = (jobs ?? [])
    .filter(
      (j) =>
        (!phase || j.phase === phase) &&
        `${j.kind} ${kinds[j.kind] ?? ""} ${j.id} ${j.session_id}`
          .toLowerCase()
          .includes(query),
    )
    .reverse();
  const pagination = useListPage(filtered, JSON.stringify([query, phase]));

  if (jobId) {
    const job = jobs?.find((item) => item.id === jobId);
    const error = errors.jobs || errors.live;
    if (job) return <JobDetail key={job.id} job={job} />;
    if (!jobs && !error) return <Skeleton className="h-40 w-full" />;
    return (
      <Notice>
        {error || "任务不存在或已从最近记录中移除。"}
        <Link to=".." relative="path">
          返回会话任务
        </Link>
      </Notice>
    );
  }

  return (
    <PagePanel
      table
      toolbar={
        <ListToolbar count={`${filtered.length} 个任务`}>
          <TextField
            label="搜索任务"
            aria-label="搜索任务"
            placeholder="任务 ID、类型或会话 ID"
            value={search}
            onValue={setSearch}
          />
          <SelectField
            label="任务状态"
            aria-label="任务状态"
            value={phase}
            onValue={setPhase}
            options={[
              { value: "", label: "全部状态" },
              ...Object.entries(phases).map(([value, { label }]) => ({
                value,
                label,
              })),
            ]}
          />
        </ListToolbar>
      }
      footer={pagination.footer}
      scrollKey={pagination.viewKey}
    >
      <DataTable
        rowOffset={pagination.rowOffset}
        headers={["任务", "状态", "会话", "日志大小", "创建时间", "操作"]}
        empty={!filtered.length}
      >
        {pagination.rows.map((j) => (
          <Row key={j.id}>
            <Cell>
              <Button variant="link" className="px-0!" asChild>
                <Link title={j.id} to={encodeURIComponent(j.id)}>
                  {kinds[j.kind] ?? j.kind} · {j.id.slice(0, 8)}
                </Link>
              </Button>
            </Cell>
            <Cell className="min-w-40 max-w-xs whitespace-normal">
              <JobStatus job={j} />
            </Cell>
            <Cell className="mono min-w-56 whitespace-normal">
              {j.session_id}
            </Cell>
            <Cell className="tabular-nums">
              {j.bytes.toLocaleString("zh-CN")} B
            </Cell>
            <Cell>{formatDateTime(j.created_at)}</Cell>
            <Cell className="min-w-32">
              <ListActions
                primary={[
                  <RowAction
                    label="查看日志"
                    icon={Terminal}
                    to={encodeURIComponent(j.id)}
                  />,
                  <CancelJob job={j} compact />,
                ]}
              />
            </Cell>
          </Row>
        ))}
      </DataTable>
    </PagePanel>
  );
}

const LogChunk = memo(function LogChunk({ block }: { block: LogBlock }) {
  return block.parts.map(({ value, style }, index) => (
    <span key={index} style={style}>
      {value}
    </span>
  ));
});

function useJobLog({ id, bytes }: Job) {
  const [log, setLog] = useState<LogBlock[] | Error>();
  const reload = useRef<(target?: number) => void>(() => {});
  useEffect(() => {
    const abort = new AbortController();
    const buffer = new JobLog();
    let loading = false;
    let pending = 0;
    // Coalesce pushes during a slow read so continuous output cannot starve it.
    reload.current = async (target = Infinity) => {
      if (buffer.offset > 0 && target <= buffer.offset) return;
      if (loading) {
        pending = Math.max(pending, target);
        return;
      }
      loading = true;
      do {
        pending = 0;
        try {
          const chunk = await api.jobLog(id, buffer.offset, abort.signal);
          if (!abort.signal.aborted) setLog(buffer.append(chunk));
        } catch (error) {
          if (!abort.signal.aborted)
            setLog(error instanceof Error ? error : new Error(String(error)));
        }
      } while (pending > buffer.offset && !abort.signal.aborted);
      loading = false;
    };
    return () => abort.abort();
  }, [id]);
  useEffect(() => {
    reload.current(bytes);
  }, [id, bytes]);
  return { log, retry: () => reload.current() };
}

function JobDetail({ job }: { job: Job }) {
  const { log, retry } = useJobLog(job);
  const output = useRef<HTMLPreElement>(null);
  const [follow, setFollow] = useState(true);
  useLayoutEffect(() => {
    const el = output.current;
    if (follow && el) el.scrollTop = el.scrollHeight;
  }, [log, follow]);
  const blocks = Array.isArray(log) ? log : [];
  const hasText = blocks.some((block) => block.text);
  const plainText = () => blocks.map((block) => block.text).join("");

  async function copy() {
    try {
      await navigator.clipboard.writeText(plainText());
      toast.success("已复制日志");
    } catch {
      toast.error("无法访问剪贴板，请手动选择日志复制。");
    }
  }
  function download() {
    const url = URL.createObjectURL(
      new Blob([plainText()], { type: "text/plain;charset=utf-8" }),
    );
    const link = document.createElement("a");
    link.href = url;
    link.download = `ostool-${job.id}.log`;
    link.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  }

  return (
    <PagePanel
      toolbar={
        <div className="flex flex-wrap items-center gap-3 px-4 py-3 wrap-anywhere">
          <Button variant="outline" size="sm" asChild>
            <Link to=".." relative="path">
              <ArrowLeft />
              返回列表
            </Link>
          </Button>
          <h2 className="font-semibold">{kinds[job.kind] ?? job.kind}</h2>
          <JobStatus job={job} />
          <div className="ml-auto">
            <CancelJob job={job} />
          </div>
        </div>
      }
      footer={
        <>
          <span className="panel-status hidden sm:inline">任务日志 · 只读</span>
          <div className="panel-footer-actions">
            <label className="mr-2 flex items-center gap-2 text-sm">
              <Switch checked={follow} onCheckedChange={setFollow} />
              自动滚动
            </label>
            <Button
              variant="outline"
              size="sm"
              disabled={!hasText}
              onClick={copy}
            >
              <Copy />
              复制
            </Button>
            <Button
              variant="outline"
              size="sm"
              disabled={!hasText}
              onClick={download}
            >
              <Download />
              下载
            </Button>
          </div>
        </>
      }
    >
      <div className="flex h-full flex-col gap-3">
        <dl className="grid grid-cols-[1fr_auto] gap-x-5 gap-y-2 text-sm sm:grid-cols-2 xl:grid-cols-[1fr_1fr_auto_auto] max-sm:[&>div:nth-child(-n+2)]:col-span-2">
          {[
            ["任务 ID", job.id],
            ["会话 ID", job.session_id],
            ["创建时间", formatDateTime(job.created_at)],
            ["日志大小", `${job.bytes.toLocaleString("zh-CN")} B`],
          ].map(([label, value]) => (
            <div key={label}>
              <dt className="text-xs text-muted-foreground">{label}</dt>
              <dd className="font-mono wrap-anywhere">{value}</dd>
            </div>
          ))}
        </dl>
        {job.log_truncated && (
          <p role="status" className="text-sm text-muted-foreground">
            日志已截断，仅可查看、复制和下载最近 256 KiB。
          </p>
        )}
        {log instanceof Error ? (
          <Notice variant="destructive">
            {log.message}
            <Button variant="outline" size="sm" onClick={retry}>
              重试
            </Button>
          </Notice>
        ) : (
          <pre
            ref={output}
            tabIndex={0}
            aria-label="只读任务日志"
            onScroll={(event) => {
              const el = event.currentTarget;
              if (
                follow &&
                el.scrollHeight - el.scrollTop - el.clientHeight > 2
              )
                setFollow(false);
            }}
            className="min-h-48 flex-1 overflow-auto rounded-md border bg-zinc-950 p-4 font-mono text-sm text-zinc-100 wrap-anywhere whitespace-pre-wrap"
          >
            {log === undefined
              ? "正在加载日志…"
              : !hasText
                ? "暂无输出"
                : blocks.map((block) => (
                    <LogChunk key={block.start} block={block} />
                  ))}
          </pre>
        )}
      </div>
    </PagePanel>
  );
}
