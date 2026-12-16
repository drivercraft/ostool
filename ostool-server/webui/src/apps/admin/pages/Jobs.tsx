import { useEffect, useState } from "react";
import { useList } from "@/api/events";
import { api } from "@/api/client";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  DataTable,
  Row,
  Cell,
  ConfirmAction,
  Notice,
} from "@/components/forms";

export default function Jobs() {
  const jobs = useList("jobs");
  const [selected, select] = useState("");
  const [log, setLog] = useState("");
  const job = jobs.find((j) => j.id === selected);
  useEffect(() => {
    if (!job) return;
    const abort = new AbortController();
    api
      .jobLog(job.id, abort.signal)
      .then((text) => {
        if (!abort.signal.aborted) setLog(text);
      })
      .catch((error) => {
        if (!abort.signal.aborted) setLog(String(error));
      });
    return () => abort.abort();
  }, [job?.id, job?.bytes, job?.phase]);
  return (
    <>
      <header className="page-header">
        <h1>运行任务</h1>
      </header>
      <p className="page-description">
        选择任务查看只读串口输出与清理结果。取消请求发出后，请等待任务结束。
      </p>
      <DataTable
        headers={["任务", "会话", "状态", "日志", "操作"]}
        empty={!jobs.length}
      >
        {[...jobs].reverse().map((j) => (
          <Row key={j.id}>
            <Cell>
              <Button
                variant="outline"
                onClick={() => {
                  if (j.id !== selected) setLog("");
                  select(j.id);
                }}
              >
                {j.kind} · {j.id.slice(0, 8)}
              </Button>
            </Cell>
            <Cell className="mono">{j.session_id}</Cell>
            <Cell>
              <Badge
                variant={
                  j.phase === "failed" || j.cleanup_error
                    ? "destructive"
                    : "secondary"
                }
              >
                {j.phase}
              </Badge>
              <small>{j.error}</small>
              <small className="text-destructive">{j.cleanup_error}</small>
            </Cell>
            <Cell>{j.bytes} B</Cell>
            <Cell>
              {["running", "queued"].includes(j.phase) && (
                <ConfirmAction
                  permission="sessions.manage"
                  label="取消任务"
                  description={`取消 ${j.kind} 任务 ${j.id}？`}
                  action={() => api.cancelJob(j.id)}
                />
              )}
            </Cell>
          </Row>
        ))}
      </DataTable>
      {job && (
        <section className="mt-6 space-y-3">
          <h2>控制台 · {job.id}</h2>
          {job.log_truncated && (
            <Notice>早期输出已超出回放上限，当前只显示最后 256 KiB。</Notice>
          )}
          <pre className="max-h-96 overflow-auto rounded-md bg-muted p-4 font-mono text-sm whitespace-pre-wrap">
            {log || "等待输出…"}
          </pre>
        </section>
      )}
    </>
  );
}
