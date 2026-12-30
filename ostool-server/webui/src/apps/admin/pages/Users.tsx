import { useForm, useController } from "react-hook-form";
import { formatDateTime } from "@/utils/time";
import { useSearchParams } from "react-router-dom";
import { Copy, UsersRound, Calendar } from "lucide-react";
import { ListActions } from "@/components/list-actions";
import { MessageToast } from "@/components/message-toast";
import { Badge } from "@/components/ui/badge";
import { Pencil as ActionEdit, Trash2 as ActionDelete } from "lucide-react";
import { RowAction } from "@/components/row-action";
import { EnableAction } from "@/components/enable-action";
import { usePermissions } from "@/components/permissions";
import { PagePanel } from "@/components/page-panel";
import { useServerList } from "@/components/server-list";
import { ListToolbar } from "@/components/list-toolbar";
import { useEffect, useId, useState } from "react";
import { api } from "@/api/resources";
import { useList, useResource } from "@/api/events";
import type { ManagedUser, UserInput } from "@/types/api.generated";
import { Button } from "@/components/ui/button";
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
  AccountPasswordField,
  TextField,
  FormGrid,
  SelectField,
  CheckField,
  DataTable,
  Row,
  Cell,
  Notice,
  ConfirmAction,
  runAction,
} from "@/components/forms";

export default function Users() {
  const [filters] = useSearchParams();
  const { user: currentUser } = usePermissions();
  const formId = useId();
  const roles = useList("roles"),
    deployment = useResource("deployment");
  const [search, setSearch] = useState("");
  const [roleFilter, setRoleFilter] = useState(filters.get("role") ?? "");
  useEffect(() => setRoleFilter(filters.get("role") ?? ""), [filters]);
  const [statusFilter, setStatusFilter] = useState("");
  const [editor, setEditor] = useState<{ id?: string } | null>(null);
  const form = useForm<UserInput>({
    defaultValues: {
      username: "",
      email: "",
      display_name: "",
      role_id: "member",
      disabled: false,
    },
  });
  const { isSubmitting } = form.formState;
  const { field: role } = useController({
    control: form.control,
    name: "role_id",
  });
  const { field: password } = useController({
    control: form.control,
    name: "password",
  });
  const { field: disabled } = useController({
    control: form.control,
    name: "disabled",
  });
  function open(user?: ManagedUser, copy = false) {
    form.reset({
      username: copy ? "" : (user?.username ?? ""),
      email: copy ? "" : (user?.email ?? ""),
      display_name: user?.display_name ?? "",
      role_id: user?.role_id ?? "member",
      disabled: user?.disabled ?? false,
    });
    setEditor({ id: copy ? undefined : user?.id });
  }
  function close() {
    form.reset();
    setEditor(null);
  }
  const pagination = useServerList("users", {
    q: search,
    role: roleFilter,
    status: statusFilter,
  });
  return (
    <>
      {deployment && !deployment.database_connected && (
        <Notice>用户管理需要连接数据库。</Notice>
      )}
      {pagination.error && <MessageToast message={pagination.error} />}
      <PagePanel
        table
        loading={pagination.loading}
        updating={pagination.updating}
        toolbar={
          <ListToolbar
            actions={
              <Button
                permission="users.manage"
                disabled={!deployment?.database_connected}
                onClick={() => open()}
              >
                创建用户
              </Button>
            }
            count={`${pagination.total} 位用户`}
          >
            <TextField
              label="搜索用户"
              value={search}
              placeholder="用户名、邮箱或显示名称"
              onValue={setSearch}
            />
            <SelectField
              label="角色筛选"
              value={roleFilter}
              onValue={setRoleFilter}
              options={[
                { value: "", label: "全部角色" },
                ...roles.map((r) => ({ value: r.id, label: r.name })),
              ]}
            />
            <SelectField
              label="账号状态"
              value={statusFilter}
              onValue={setStatusFilter}
              options={[
                { value: "", label: "全部状态" },
                { value: "false", label: "正常" },
                { value: "true", label: "已禁用" },
              ]}
            />
          </ListToolbar>
        }
        footer={pagination.footer}
        scrollKey={pagination.viewKey}
      >
        <DataTable
          rowOffset={pagination.rowOffset}
          headers={[
            "用户",
            "角色",
            "状态",
            "账号安全",
            "最近登录",
            "创建时间",
            "操作",
          ]}
          empty={!pagination.rows.length}
        >
          {pagination.rows.map((user) => (
            <Row key={user.id}>
              <Cell>
                <strong>{user.username}</strong>
                {user.display_name && <small>{user.display_name}</small>}
                <small>{user.email}</small>
              </Cell>
              <Cell>
                {roles.find((r) => r.id === user.role_id)?.name ?? user.role_id}
              </Cell>
              <Cell>
                <Badge variant={user.disabled ? "destructive" : "success"}>
                  {user.disabled ? "已禁用" : "正常"}
                </Badge>
              </Cell>
              <Cell>
                <span>
                  {user.email_verified_at ? "邮箱已验证" : "邮箱未验证"}
                </span>
                <small>
                  {user.mfa_enabled ? "双重验证已启用" : "双重验证未启用"}
                </small>
              </Cell>
              <Cell>
                {user.last_login_at
                  ? formatDateTime(user.last_login_at)
                  : "尚未登录"}
                <small>{user.last_login_ip}</small>
              </Cell>
              <Cell>{formatDateTime(user.created_at)}</Cell>
              <Cell>
                <ListActions
                  edit={
                    <RowAction
                      label="修改"
                      permission="users.manage"
                      icon={ActionEdit}
                      onClick={() => open(user)}
                    />
                  }
                  enable={
                    <EnableAction
                      enabled={!user.disabled}
                      name={`用户 ${user.username}`}
                      permission="users.manage"
                      disabled={currentUser?.id === user.id}
                      action={(enabled) =>
                        api.setUserDisabled(user.id, !enabled)
                      }
                    />
                  }
                >
                  <RowAction
                    label="基于此新建"
                    icon={Copy}
                    permission="users.manage"
                    onClick={() => open(user, true)}
                  />
                  <RowAction
                    label="转到角色"
                    icon={UsersRound}
                    permission="roles.read"
                    to={`/users/roles/${encodeURIComponent(user.role_id)}`}
                  />
                  <RowAction
                    label="转到租赁"
                    icon={Calendar}
                    permission="rentals.read"
                    to={`/rentals?user=${encodeURIComponent(user.id)}`}
                  />
                  <ConfirmAction
                    permission="users.manage"
                    icon={ActionDelete}
                    label="删除"
                    description={`永久删除 ${user.email} 及其登录令牌？`}
                    action={() => api.deleteUser(user.id)}
                  />
                </ListActions>
              </Cell>
            </Row>
          ))}
        </DataTable>
      </PagePanel>
      <Dialog
        open={!!editor}
        onOpenChange={(v) => {
          if (!v && !isSubmitting) close();
        }}
      >
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{editor?.id ? "编辑用户" : "创建用户"}</DialogTitle>
          </DialogHeader>
          <DialogBody>
            <DialogDescription>
              修改用户名、角色、密码或状态会撤销该用户已有的登录令牌。不能禁用、删除自己或移除自己的管理权限。
            </DialogDescription>
            {editor && (
              <FormGrid asChild>
                <form
                  id={formId}
                  onSubmit={form.handleSubmit(async (draft) => {
                    if (
                      await runAction(
                        () =>
                          editor.id
                            ? api.updateUser(editor.id, draft)
                            : api.createUser(draft),
                        "用户已保存",
                      )
                    )
                      close();
                  })}
                >
                  <TextField
                    label="用户名"
                    required
                    minLength={3}
                    maxLength={40}
                    pattern="[A-Za-z0-9][A-Za-z0-9_-]{2,39}"
                    placeholder="3–40 位字母、数字、下划线或短横线"
                    autoComplete="off"
                    {...form.register("username")}
                  />
                  <TextField
                    label="邮箱"
                    type="email"
                    required
                    {...form.register("email")}
                  />
                  <TextField
                    label="显示名称"
                    maxLength={120}
                    {...form.register("display_name")}
                  />
                  <SelectField
                    label="角色"
                    value={role.value}
                    onValue={role.onChange}
                    options={roles
                      .filter((r) => r.enabled || r.id === role.value)
                      .map((r) => ({
                        value: r.id,
                        label: r.enabled ? r.name : `${r.name}（已停用）`,
                      }))}
                  />
                  <AccountPasswordField
                    label={editor.id ? "新密码（留空保留）" : "初始密码"}
                    required={!editor.id}
                    minLength={8}
                    maxLength={1024}
                    autoComplete="new-password"
                    value={password.value ?? ""}
                    onValue={(v) => password.onChange(v || undefined)}
                    disabled={isSubmitting}
                  />
                  <CheckField
                    label="禁用账号"
                    checked={disabled.value}
                    onChange={disabled.onChange}
                  />
                </form>
              </FormGrid>
            )}
          </DialogBody>
          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              disabled={isSubmitting}
              onClick={close}
            >
              取消
            </Button>
            <Button type="submit" form={formId} disabled={isSubmitting}>
              {isSubmitting ? "保存中…" : "保存用户"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  );
}
