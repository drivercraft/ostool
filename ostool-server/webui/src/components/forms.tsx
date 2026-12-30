import { pageEvents } from "@/api/events";
import {
  createContext,
  useContext,
  useId,
  useRef,
  useState,
  Children,
  cloneElement,
  isValidElement,
  type ReactNode,
  type ComponentProps,
} from "react";
import {
  ListLayoutProvider,
  ListLayoutToggle,
  useListLayout,
} from "./list-layout";
import { toast } from "sonner";
import { CircleAlert, Inbox, type LucideIcon } from "lucide-react";
import { RowAction } from "./row-action";
import { Button } from "@/components/ui/button";
import { Textarea } from "@/components/ui/textarea";
import { Skeleton } from "@/components/ui/skeleton";
import { Input } from "@/components/ui/input";
import { NativeSelect } from "@/components/ui/native-select";
import { Switch } from "@/components/ui/switch";
import { Field, FieldGroup, FieldLabel } from "@/components/ui/field";
import {
  Popover,
  PopoverTrigger,
  PopoverContent,
} from "@/components/ui/popover";
import { Alert, AlertDescription } from "@/components/ui/alert";
import {
  Dialog,
  DialogContent,
  DialogHeader,
  DialogBody,
  DialogTitle,
  DialogDescription,
  DialogFooter,
} from "@/components/ui/dialog";
import {
  Table,
  TableHeader,
  TableRow,
  TableHead,
  TableBody,
  TableCell,
} from "@/components/ui/table";
import {
  Empty,
  EmptyHeader,
  EmptyTitle,
  EmptyMedia,
} from "@/components/ui/empty";

const inputHints: Record<string, string> = {
  ID: "开发板的唯一标识；新增时留空可自动生成，编辑后会影响按 ID 访问。",
  配置文件: "服务器上的绝对路径，例如 /etc/default/tftpd-hpa。",
  服务名: "由 systemd 管理的 TFTP 服务名称，例如 tftpd-hpa。",
  运行用户: "运行该服务的系统用户，例如 tftp。",
  监听地址: "IP:端口；仅监听端口可使用 :69，具体格式遵循所选服务。",
  启动选项:
    "传递给 TFTP 服务的参数；使用只读映射 -l -s --map-file /etc/ostool-server-tftp.rules。",
  上电命令: "在服务器执行的电源开启命令；仅填写受信任的管理员命令。",
  下电命令: "在服务器执行的电源关闭命令；会话释放时可能自动执行。",
  新密码: "至少 8 个字符，最多 1024 字节，不能包含空白字符。",
  当前密码: "验证当前登录账号的密码；此内容不会显示在审计日志中。",
  使用用户: "选择已启用用户；租赁生效后该用户可在指定时段使用设备。",
  板型: "例如 rk3568、qemu-aarch64；CLI 按板型选择可用设备。",
  标签: "多个标签使用英文逗号分隔，用于筛选和分类。",
  备注: "选填；仅记录用途和说明，不要填写密码、令牌等凭据。",
  波特率: "串口每秒位数，例如 115200；应与设备固件配置一致。",
  根目录: "服务器上的绝对目录路径，例如 /srv/ostool/tftp。",
  绑定地址: "IP:端口，例如 0.0.0.0:69；IPv6 使用 [::]:69。",
  网络接口: "选择开发板所在网卡，服务器通过该接口解析设备网络地址。",
  "Session 文件上传上限（MiB）":
    "单个会话文件的大小上限，单位 MiB，必须为大于零的整数。",
  邮箱: "请输入可接收邮件的完整邮箱地址，例如 name@example.com。",
  显示名称: "用于页面和操作记录中的展示，不作为登录凭据。",
  角色名称: "使用便于识别的名称；名称本身不会授予额外权限。",
  指定开发板: "仅可选择已启用设备；日历灰色时段表示已占用或已过期。",
};

export function FieldHelp({
  label,
  children,
}: {
  label: string;
  children?: ReactNode;
}) {
  if (!children) return null;
  return (
    <Popover>
      <PopoverTrigger asChild>
        <button
          type="button"
          className="field-help-trigger"
          aria-label={`${label}说明`}
        >
          <CircleAlert aria-hidden="true" />
        </button>
      </PopoverTrigger>
      <PopoverContent
        className="field-help-content"
        role="note"
        aria-label={`${label}说明`}
      >
        {children}
      </PopoverContent>
    </Popover>
  );
}

export function FieldTitle({
  label,
  hint,
  status,
  htmlFor,
}: {
  label: string;
  hint?: ReactNode;
  status?: ReactNode;
  htmlFor?: string;
}) {
  return (
    <div className="field-title-row">
      <FieldLabel htmlFor={htmlFor}>{label}</FieldLabel>
      {status && <span className="ml-auto shrink-0">{status}</span>}
      <FieldHelp label={label}>{hint}</FieldHelp>
    </div>
  );
}

export function TextField({
  label,
  hint,
  type,
  status,
  fullWidth = type === "url" || type === "file",
  onValue,
  ...props
}: ComponentProps<typeof Input> & {
  label: string;
  hint?: string;
  status?: ReactNode;
  fullWidth?: boolean;
  onValue?: (value: string) => void;
}) {
  const id = useId();
  const description =
    hint ?? props["aria-description"] ?? props.title ?? inputHints[label];
  return (
    <Field className={fullWidth ? "full-width" : undefined}>
      <FieldTitle
        htmlFor={id}
        label={label}
        hint={description}
        status={status}
      />
      <Input
        id={id}
        type={type}
        {...props}
        placeholder={props.placeholder ?? `请输入${label}`}
        title={props.title}
        aria-description={
          props["aria-description"] ?? (description || undefined)
        }
        onChange={onValue ? (e) => onValue(e.target.value) : props.onChange}
      />
    </Field>
  );
}
export function AccountPasswordField({
  onValue,
  ...props
}: Omit<ComponentProps<typeof TextField>, "type" | "onChange" | "onValue"> & {
  onValue: (value: string) => void;
}) {
  return (
    <TextField
      type="password"
      hint={inputHints[props.label] ?? "输入或粘贴时会自动移除空格等空白字符。"}
      {...props}
      onValue={(value) => onValue(value.replace(/\p{White_Space}/gu, ""))}
    />
  );
}

export function TextareaField({
  label,
  hint,
  fullWidth = true,
  onValue,
  ...props
}: Omit<ComponentProps<typeof Textarea>, "onChange"> & {
  label: string;
  hint?: string;
  fullWidth?: boolean;
  onValue: (value: string) => void;
}) {
  const id = useId();
  const description =
    hint ?? props["aria-description"] ?? props.title ?? inputHints[label];
  return (
    <Field className={fullWidth ? "full-width" : undefined}>
      <FieldTitle htmlFor={id} label={label} hint={description} />
      <Textarea
        id={id}
        rows={2}
        {...props}
        placeholder={props.placeholder ?? `请输入${label}`}
        title={props.title}
        aria-description={
          props["aria-description"] ?? (description || undefined)
        }
        onChange={(e) => onValue(e.target.value)}
      />
    </Field>
  );
}
export function SelectField({
  label,
  hint,
  options,
  onValue,
  ...props
}: Omit<ComponentProps<typeof NativeSelect>, "onChange"> & {
  label: string;
  hint?: string;
  options: { value: string; label: string; disabled?: boolean }[];
  onValue: (value: string) => void;
}) {
  const id = useId();
  const description =
    hint ?? props["aria-description"] ?? props.title ?? inputHints[label];
  const optionsWithCurrent = [...options];
  if (props.value && !options.some((o) => o.value === props.value))
    optionsWithCurrent.unshift({
      value: String(props.value),
      label: `${props.value}（当前未检测到）`,
    });
  return (
    <Field>
      <FieldTitle htmlFor={id} label={label} hint={description} />
      <NativeSelect
        id={id}
        className="w-full"
        {...props}
        title={props.title}
        aria-description={
          props["aria-description"] ?? (description || undefined)
        }
        onChange={(e) => onValue(e.target.value)}
      >
        {optionsWithCurrent.map((o) => (
          <option key={o.value} value={o.value} disabled={o.disabled}>
            {o.label}
          </option>
        ))}
      </NativeSelect>
    </Field>
  );
}
export function CheckField({
  label,
  hint,
  checked,
  onChange,
  disabled,
}: {
  label: string;
  checked: boolean;
  hint?: string;
  onChange: (value: boolean) => void;
  disabled?: boolean;
}) {
  const id = useId();
  return (
    <Field>
      <FieldTitle htmlFor={id} label={label} hint={hint} />
      <div className="switch-field-control">
        <Switch
          id={id}
          checked={checked}
          aria-description={hint || undefined}
          onCheckedChange={onChange}
          disabled={disabled}
        />
      </div>
    </Field>
  );
}
export function Section({
  title,
  hint,
  children,
  columns,
}: {
  title: string;
  hint?: string;
  children: ReactNode;
  columns?: 2 | 3;
}) {
  return (
    <section className="form-section">
      <div>
        <h2>{title}</h2>
        {hint && <p className="hint">{hint}</p>}
      </div>
      <FormGrid columns={columns}>{children}</FormGrid>
    </section>
  );
}

export function FormGrid({
  columns = 3,
  className = "",
  ...props
}: ComponentProps<typeof FieldGroup> & { columns?: 2 | 3 }) {
  return (
    <FieldGroup
      {...props}
      data-columns={columns}
      className={`form-fields ${className}`}
    />
  );
}

export function FormRow({ className = "", ...props }: ComponentProps<"div">) {
  return <div {...props} className={`form-row full-width ${className}`} />;
}

export function ReloadNotice({
  children,
  onReload,
  label = "载入服务器版本",
}: {
  children: ReactNode;
  onReload: () => void;
  label?: string;
}) {
  return (
    <Notice>
      {children}
      <Button type="button" variant="outline" onClick={onReload}>
        {label}
      </Button>
    </Notice>
  );
}
export function Notice({
  children,
  variant = "default",
}: {
  children: ReactNode;
  variant?: ComponentProps<typeof Alert>["variant"];
}) {
  return (
    <Alert variant={variant}>
      <AlertDescription>{children}</AlertDescription>
    </Alert>
  );
}
/** Form submission state belongs to RHF. Only notify the identity that started the write. */
export async function runAction(
  action: () => Promise<unknown>,
  message: string | false = "操作成功",
  onError?: (message: string) => void,
) {
  const current = pageEvents().mutationScope();
  try {
    await action();
    if (!current()) return false;
    if (message) toast.success(message);
    return true;
  } catch (error) {
    if (current()) {
      const reason = error instanceof Error ? error.message : String(error);
      onError?.(reason);
      toast.error(reason);
    }
    return false;
  }
}

export function useAction() {
  const [pending, setPending] = useState(false);
  const [error, setError] = useState("");
  const running = useRef(false);
  async function run(
    action: () => Promise<unknown>,
    message: string | false = "操作成功",
  ) {
    if (running.current) return false;
    running.current = true;
    setPending(true);
    setError("");
    try {
      return await runAction(action, message, setError);
    } finally {
      running.current = false;
      setPending(false);
    }
  }
  return { pending, error, run };
}
export function ConfirmAction({
  label,
  description,
  action,
  disabled,
  triggerVariant = "destructive",
  permission,
  icon,
}: {
  label: string;
  description: string;
  action: () => Promise<unknown>;
  disabled?: boolean;
  triggerVariant?: "ghost" | "destructive";
  permission?: string;
  icon?: LucideIcon;
}) {
  const [open, setOpen] = useState(false);
  const task = useAction();
  return (
    <>
      {icon ? (
        <RowAction
          keepMenuOpen
          label={label}
          permission={permission}
          icon={icon}
          variant={triggerVariant}
          disabled={disabled}
          onClick={() => setOpen(true)}
        />
      ) : (
        <Button
          type="button"
          permission={permission}
          variant={triggerVariant}
          size="sm"
          disabled={disabled}
          onClick={() => setOpen(true)}
        >
          {label}
        </Button>
      )}
      <Dialog
        open={open}
        onOpenChange={(v) => {
          if (!task.pending) setOpen(v);
        }}
      >
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{label}</DialogTitle>
          </DialogHeader>
          <DialogBody>
            <DialogDescription>{description}</DialogDescription>
          </DialogBody>
          <DialogFooter>
            <Button
              variant="outline"
              onClick={() => setOpen(false)}
              disabled={task.pending}
            >
              取消
            </Button>
            <Button
              variant="destructive"
              disabled={task.pending}
              onClick={() =>
                void task.run(action, "操作已提交").then((ok) => {
                  if (ok) setOpen(false);
                })
              }
            >
              {task.pending ? "提交中…" : "确认"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  );
}
export const ListDataLoadingContext = createContext(false);

export function DataTable({
  headers,
  children,
  empty,
  layout = "switchable",
  rowOffset = 0,
}: {
  headers: string[];
  children: ReactNode;
  empty?: boolean;
  layout?: "switchable" | "table";
  rowOffset?: number;
}) {
  const view = useListLayout();
  const loading = useContext(ListDataLoadingContext);
  if (layout === "switchable" && !view)
    return (
      <ListLayoutProvider
        storageKey={`${window.location.pathname}:${headers.join("/")}`}
      >
        <div className="standalone-layout-tools">
          <ListLayoutToggle />
        </div>
        <DataTable headers={headers} empty={empty} rowOffset={rowOffset}>
          {children}
        </DataTable>
      </ListLayoutProvider>
    );
  if (layout === "switchable" && view?.layout === "cards" && loading)
    return (
      <div className="data-card-grid" role="status" aria-label="正在加载数据">
        {[0, 1, 2].map((index) => (
          <div className="data-card" key={index}>
            <Skeleton className="h-5 w-2/3" />
            <Skeleton className="mt-6 h-20 w-full" />
          </div>
        ))}
      </div>
    );
  if (layout === "switchable" && view?.layout === "cards" && empty)
    return <ListEmpty />;
  if (layout === "switchable" && view?.layout === "cards")
    return (
      <div className="data-card-grid" role="list" aria-label="卡片列表">
        {Children.toArray(children).map((row, rowIndex) => {
          if (!isValidElement<{ children?: ReactNode }>(row)) return null;
          const cells = Children.toArray(row.props.children).filter(
            isValidElement<{ children?: ReactNode; className?: string }>,
          );
          return (
            <article
              className="data-card"
              role="listitem"
              key={row.key ?? rowIndex}
            >
              <div
                className={`data-card-title ${cells[0]?.props.className ?? ""}`}
              >
                <span className="data-card-number">
                  编号 {rowOffset + rowIndex + 1}
                </span>
                {cells[0]?.props.children}
              </div>
              <dl>
                {cells.slice(1).map((cell, index) => (
                  <div
                    className={
                      headers[index + 1] === "操作"
                        ? "data-card-actions"
                        : "data-card-field"
                    }
                    key={index}
                  >
                    <dt>{headers[index + 1]}</dt>
                    <dd className={cell.props.className}>
                      {cell.props.children}
                    </dd>
                  </div>
                ))}
              </dl>
            </article>
          );
        })}
      </div>
    );
  return (
    <div className={`table-frame${empty && !loading ? " is-empty" : ""}`}>
      <Table>
        <TableHeader>
          <TableRow>
            <TableHead className="row-number">编号</TableHead>
            {headers.map((h, index) => (
              <TableHead key={`${index}:${h}`}>{h}</TableHead>
            ))}
          </TableRow>
        </TableHeader>
        <TableBody>
          {loading
            ? [0, 1, 2].map((row) => (
                <TableRow key={row}>
                  <TableCell className="row-number">
                    <Skeleton className="h-4 w-6" />
                  </TableCell>
                  {headers.map((header, index) => (
                    <TableCell key={`${index}:${header}`}>
                      <Skeleton className="my-2 h-4 w-3/4" />
                    </TableCell>
                  ))}
                </TableRow>
              ))
            : empty
              ? null
              : Children.toArray(children).map((row, index) =>
                  isValidElement<{ children?: ReactNode }>(row)
                    ? cloneElement(
                        row,
                        {},
                        <TableCell className="row-number" key="row-number">
                          {rowOffset + index + 1}
                        </TableCell>,
                        row.props.children,
                      )
                    : row,
                )}
        </TableBody>
      </Table>
      {loading && (
        <span className="sr-only" role="status">
          正在加载数据
        </span>
      )}
      {!loading && empty && <ListEmpty />}
    </div>
  );
}
function ListEmpty() {
  return (
    <Empty className="list-empty" role="status" aria-label="暂无数据">
      <EmptyHeader>
        <EmptyMedia>
          <Inbox aria-hidden="true" />
        </EmptyMedia>
        <EmptyTitle>暂无数据</EmptyTitle>
      </EmptyHeader>
    </Empty>
  );
}
export { TableRow as Row, TableCell as Cell };
export const options = (values: string[]) =>
  values.map((value) => ({ value, label: value }));
export function ReadonlyInfo({
  entries,
}: {
  entries: Record<string, unknown>;
}) {
  return (
    <dl className="facts">
      {Object.entries(entries).map(([k, v]) => (
        <div key={k}>
          <dt>{k}</dt>
          <dd>{v === true ? "是" : v === false ? "否" : String(v ?? "—")}</dd>
        </div>
      ))}
    </dl>
  );
}
