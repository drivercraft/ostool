import { formatDateTime } from "@/utils/time";
import { useEffect, useState, type ComponentProps } from "react";
import { CircleStop, Terminal } from "lucide-react";
import { api } from "@/api/client";
import { useList, type Resources } from "@/api/events";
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
import {
  Dialog,
  DialogBody,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";

type Job = Resources["jobs"][number];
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

export default function Jobs() {
  const jobs = useList("jobs");
  const [search, setSearch] = useState("");
  const [phase, setPhase] = useState("");
  const [selected, select] = useState<{
    id: string;
    trigger: HTMLButtonElement;
  }>();
  const job = jobs.find((j) => j.id === selected?.id);
  const query = search.trim().toLowerCase();
  const filtered = jobs
    .filter(
      (j) =>
        (!phase || j.phase === phase) &&
        `${j.kind} ${j.id} ${j.session_id}`.toLowerCase().includes(query),
    )
    .reverse();
  const pagination = useListPage(filtered, JSON.stringify([query, phase]));

  return (
    <>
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
                <Button
                  variant="link"
                  className="px-0!"
                  title={j.id}
                  aria-haspopup="dialog"
                  onClick={(event) =>
                    select({ id: j.id, trigger: event.currentTarget })
                  }
                >
                  {j.kind} · {j.id.slice(0, 8)}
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
                      aria-haspopup="dialog"
                      onClick={(event) =>
                        select({ id: j.id, trigger: event.currentTarget })
                      }
                    />,
                    (j.phase === "running" || j.phase === "queued") && (
                      <ConfirmAction
                        permission="sessions.manage"
                        icon={CircleStop}
                        label="取消任务"
                        description={`取消 ${j.kind} 任务 ${j.id}？发出取消请求后，请等待任务结束。`}
                        action={() => api.cancelJob(j.id)}
                      />
                    ),
                  ]}
                />
              </Cell>
            </Row>
          ))}
        </DataTable>
      </PagePanel>
      <Dialog
        open={!!job}
        onOpenChange={(open) => {
          if (!open) select(undefined);
        }}
      >
        {job && selected && (
          <JobConsole key={job.id} job={job} trigger={selected.trigger} />
        )}
      </Dialog>
    </>
  );
}

function JobConsole({
  job,
  trigger,
}: {
  job: Job;
  trigger: HTMLButtonElement;
}) {
  const [log, setLog] = useState<string | Error>();
  useEffect(() => {
    const abort = new AbortController();
    api
      .jobLog(job.id, abort.signal)
      .then((text) => {
        if (!abort.signal.aborted) setLog(text);
      })
      .catch((error) => {
        if (!abort.signal.aborted)
          setLog(error instanceof Error ? error : new Error(String(error)));
      });
    return () => abort.abort();
  }, [job.id, job.bytes, job.phase]);

  return (
    <DialogContent
      onCloseAutoFocus={() => trigger.focus({ preventScroll: true })}
    >
      <DialogHeader>
        <DialogTitle>任务控制台 · {job.kind}</DialogTitle>
      </DialogHeader>
      <DialogBody className="wrap-anywhere [&>[role=alert]]:my-0">
        <div className="space-y-2">
          <DialogDescription>只读串口输出 · {job.id}</DialogDescription>
          <JobStatus job={job} />
        </div>
        {job.log_truncated && (
          <Notice>早期输出已超出回放上限，当前只显示最后 256 KiB。</Notice>
        )}
        {log instanceof Error ? (
          <Notice variant="destructive">{log.message}</Notice>
        ) : (
          <pre
            tabIndex={0}
            aria-label="只读串口输出"
            className="max-h-[50dvh] overflow-auto rounded-md border bg-muted p-4 font-mono text-sm whitespace-pre-wrap"
          >
            {log === undefined ? "正在加载日志…" : log || "暂无输出"}
          </pre>
        )}
      </DialogBody>
    </DialogContent>
  );
}
