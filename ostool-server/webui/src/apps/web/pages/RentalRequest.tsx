import { BoardName } from "@/apps/web/components/board-name";
import { durationWarning, requestTimeError } from "@/utils/auto-approval";
import {
  Dialog,
  DialogContent,
  DialogHeader,
  DialogBody,
  DialogTitle,
  DialogDescription,
  DialogFooter,
} from "@/components/ui/dialog";
import { toast } from "sonner";
import { MessageToast } from "@/components/message-toast";
import { useCallback, useEffect, useId, useState } from "react";
import { Link, Navigate, useLocation, useNavigate } from "react-router-dom";
import { api, type AuthUser } from "@/api/client";
import {
  account,
  useAccountConnection,
  useAccountErrors,
  useAccountResource,
  site,
  useDeviceDocument,
} from "@/api/events";
import { useSiteSession } from "@/apps/web/session";
import { BoardVisual } from "@/apps/web/components/board-visual";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import {
  TextField,
  SelectField,
  Notice,
  FormGrid,
  useAction,
} from "@/components/forms";
import { PagePanel, EditorFooter } from "@/components/page-panel";
import { queryKey } from "@/components/server-list";
import type { CatalogBoard } from "@/types/api";
import { RentalCalendar } from "@/components/rental-calendar";
import {
  localDateTime,
  rentalConflicts,
  type RentalWindow,
} from "@/utils/rental-calendar";

const localDate = (offset: number) =>
  localDateTime(new Date(Date.now() + offset));

/** A single application page shared by device cards and the member workspace. */
export default function RentalRequest() {
  const { user, checking, error } = useSiteSession();
  const location = useLocation();
  const connection = useAccountConnection();
  if (!checking && !user && !error)
    return (
      <Navigate
        replace
        to={`/login?redirect=${encodeURIComponent(location.pathname + location.search)}`}
      />
    );
  return (
    <main className="public-inner-page rental-request-page">
      <div className="member-heading">
        <div>
          <h1>租赁申请</h1>
          <p>
            选择开发板的空闲时段并提交申请；符合免审批策略时自动通过，其余等待管理员审核。
          </p>
        </div>
        <Button asChild variant="outline">
          <Link to="/account/requests">申请记录</Link>
        </Button>
      </div>
      {checking ? (
        <Skeleton className="h-72 w-full" />
      ) : error ? (
        <MessageToast message={error} />
      ) : (
        user && (
          <>
            {connection === "reconnecting" && (
              <MessageToast
                kind="warning"
                message="连接暂时中断，输入已保留，恢复后自动同步。"
              />
            )}
            <RentalRequestEditor user={user} />
          </>
        )
      )}
    </main>
  );
}

function RentalRequestEditor({ user }: { user: AuthUser }) {
  const catalog = useAccountResource("catalog"),
    availability = useAccountResource("availability") ?? [];
  if (!catalog)
    return (
      <PagePanel>
        <Skeleton className="h-48 w-full" />
      </PagePanel>
    );
  if (!catalog.length)
    return (
      <PagePanel
        className="rental-request-panel"
        footer={
          <Button asChild variant="outline">
            <Link to="/account/requests">取消</Link>
          </Button>
        }
      >
        <Notice>暂无可申请的设备，请联系管理员。</Notice>
      </PagePanel>
    );
  return (
    <RentalRequestForm
      user={user}
      catalog={catalog}
      availability={availability}
    />
  );
}
function RentalRequestForm({
  user,
  catalog,
  availability,
}: {
  user: AuthUser;
  catalog: CatalogBoard[];
  availability: RentalWindow[];
}) {
  const selectedDocument = useDeviceDocument();
  const location = useLocation(),
    navigate = useNavigate(),
    formId = useId(),
    task = useAction();
  const [board, setBoard] = useState(() => {
    const requested = new URLSearchParams(location.search).get("board");
    return requested ?? catalog[0]?.id ?? "";
  });
  const [start, setStart] = useState(() => localDate(3600000)),
    [end, setEnd] = useState(() => localDate(7200000)),
    [notes, setNotes] = useState("");
  const [range, setRange] = useState<{ from?: string; to?: string }>({});
  const onRangeChange = useCallback(
    (from: Date, to: Date) =>
      setRange((old) =>
        old.from === from.toISOString() && old.to === to.toISOString()
          ? old
          : { from: from.toISOString(), to: to.toISOString() },
      ),
    [],
  );
  const filters = { board, ...range },
    identity = queryKey(filters);
  useEffect(() => {
    account.setEditorFilters(filters);
  }, [identity]);
  useEffect(() => () => account.setEditorFilters(null), []);
  const query = useAccountResource("availability_query"),
    error = useAccountErrors().availability;
  const ready = !!query && queryKey(query) === identity && !error;
  const bookings = availability.filter((item) => item.board_id === board);
  const conflicts = rentalConflicts(
    bookings,
    Date.parse(start),
    Date.parse(end),
  );
  const valid =
    Number.isFinite(Date.parse(start)) &&
    Number.isFinite(Date.parse(end)) &&
    Date.parse(start) < Date.parse(end);
  const selectedBoard = catalog.find((item) => item.id === board);
  const boardExists = !!selectedBoard;
  const automaticRole =
    user.is_admin || user.permissions?.includes("board.instant");
  const policy = user.allocation_policy;
  const document =
    selectedDocument?.id === board ? selectedDocument.document : null;
  const [confirmation, setConfirmation] = useState<string | null>(null);
  const warning =
    selectedBoard?.auto_approval_available && policy
      ? durationWarning(Date.parse(start), Date.parse(end), policy)
      : null;
  async function submit(confirmedWarning?: string) {
    const timeError = requestTimeError(
      Date.parse(start),
      Date.parse(end),
      Date.now(),
    );
    if (timeError) {
      toast.error(timeError);
      return;
    }
    if (warning && warning !== confirmedWarning) {
      setConfirmation(warning);
      return;
    }
    const ok = await task.run(async () => {
      if (!boardExists) throw new Error("请选择可申请的设备");
      if (conflicts.length) throw new Error("所选时段不可用，请选择空闲时段");
      if (!ready) throw new Error("请等待日历同步完成");
      const result = await api.applyRental({
        board_id: board,
        starts_at: new Date(start).toISOString(),
        ends_at: new Date(end).toISOString(),
        notes,
      });
      toast.success(
        result.status === "auto_approved"
          ? "申请已自动通过，可在所选时段使用开发板"
          : result.decision_note,
      );
    }, false);
    if (ok) navigate("/account/requests");
  }
  useEffect(() => {
    site.setDeviceDocument(board || null);
    return () => site.setDeviceDocument(null);
  }, [board]);
  return (
    <div className="rental-request-layout">
      <Dialog
        open={!!confirmation}
        onOpenChange={(open) => {
          if (!open && !task.pending) setConfirmation(null);
        }}
      >
        <DialogContent>
          <DialogHeader>
            <DialogTitle>转人工审核</DialogTitle>
          </DialogHeader>
          <DialogBody>
            <DialogDescription>{confirmation}</DialogDescription>
          </DialogBody>
          <DialogFooter>
            <Button
              variant="outline"
              disabled={task.pending}
              onClick={() => setConfirmation(null)}
            >
              返回修改
            </Button>
            <Button
              disabled={task.pending}
              onClick={() => void submit(confirmation ?? undefined)}
            >
              继续提交
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
      <aside className="rental-device-summary" aria-label="所选设备信息">
        <div className="rental-device-image">
          {document?.image_url ? (
            <img
              src={document.image_url}
              alt={`${document.title || board} 开发板`}
              referrerPolicy="no-referrer"
            />
          ) : (
            <BoardVisual
              label={selectedBoard?.board_type || "DEVELOPMENT BOARD"}
              compact
            />
          )}
        </div>
        <div className="rental-device-copy">
          <span className="section-label">YOUR NEXT HARDWARE</span>
          <h2>
            <BoardName id={board} name={document?.title} />
          </h2>
          <p>
            {document?.summary || "选择使用时段，给下一次开发留出专属空间。"}
          </p>
          <div className="device-detail-tags">
            {selectedBoard?.tags.map((tag) => (
              <span key={tag}>{tag}</span>
            ))}
          </div>
          <dl>
            <div>
              <dt>设备标识</dt>
              <dd>{board || "—"}</dd>
            </div>
            <div>
              <dt>开发板类型</dt>
              <dd>{selectedBoard?.board_type || "—"}</dd>
            </div>
            {document?.specifications.map((item, index) => (
              <div key={index}>
                <dt>{item.name}</dt>
                <dd>{item.value}</dd>
              </div>
            ))}
          </dl>
          {boardExists && (
            <Button asChild variant="outline">
              <Link to={`/devices/${encodeURIComponent(board)}`}>
                查看设备详情
              </Link>
            </Button>
          )}
        </div>
      </aside>
      <PagePanel
        className="rental-editor-panel rental-request-panel"
        toolbar={
          <FormGrid asChild columns={2}>
            <form
              id={formId}
              className="rental-editor-form"
              onSubmit={(event) => {
                event.preventDefault();
                void submit();
              }}
            >
              <TextField
                label="申请用户"
                value={
                  user.display_name
                    ? user.display_name + " · " + user.email
                    : user.email
                }
                readOnly
              />
              <SelectField
                label="申请开发板"
                value={board}
                onValue={setBoard}
                disabled={task.pending}
                options={catalog.map((item) => ({
                  value: item.id,
                  label:
                    item.id +
                    " · " +
                    item.board_type +
                    (item.auto_approval_available ? "（免审批）" : ""),
                }))}
              />
              <TextField
                label="开始时间"
                type="datetime-local"
                step="0.001"
                required
                value={start}
                onValue={setStart}
              />
              <TextField
                label="结束时间"
                type="datetime-local"
                step="0.001"
                required
                value={end}
                onValue={setEnd}
              />
              <TextField
                label="申请说明"
                fullWidth
                maxLength={2000}
                value={notes}
                onValue={setNotes}
              />
            </form>
          </FormGrid>
        }
        footer={
          <EditorFooter
            status={
              conflicts.length
                ? "所选时段已有租赁"
                : "提交后根据免审批策略自动通过或等待审核，通过后预留所选时段"
            }
          >
            <Button asChild variant="outline">
              <Link to="/account/requests">取消</Link>
            </Button>
            <Button
              type="submit"
              form={formId}
              disabled={
                task.pending ||
                !ready ||
                !boardExists ||
                !valid ||
                conflicts.length > 0
              }
            >
              {task.pending ? "提交中…" : "提交申请"}
            </Button>
          </EditorFooter>
        }
      >
        {error && <MessageToast message={error} />}
        {!boardExists && (
          <MessageToast
            kind="warning"
            message="所选设备目前不可申请，请重新选择。"
          />
        )}
        {conflicts.length > 0 && (
          <MessageToast
            kind="warning"
            message="所选时段不可用，请调整时间或在日历中选择空闲时段。"
          />
        )}
        {warning && <Notice>{warning}</Notice>}
        {boardExists && automaticRole && (
          <Notice>
            {!selectedBoard.auto_approval_available
              ? "该设备未开放自动审批或不在当前角色的免审批范围，提交后需管理员审核。"
              : policy
                ? `该设备支持自动审批。免审批时长为 ${policy.min_available_minutes}–${policy.max_duration_minutes} 分钟，每用户同板型预约并发最多 ${policy.max_concurrent_sessions} 台；提交时由服务器检查。`
                : "该设备支持自动审批，提交时会检查申请时长和并发限制。"}
          </Notice>
        )}
        {boardExists && (
          <RentalCalendar
            disabled={!ready}
            onRangeChange={onRangeChange}
            bookings={bookings}
            startsAt={start}
            endsAt={end}
            onSelect={(from, to) => {
              setStart(localDateTime(from));
              setEnd(localDateTime(to));
            }}
          />
        )}
      </PagePanel>
    </div>
  );
}
