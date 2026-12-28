import { useId, useState } from "react";
import {
  Link,
  useNavigate,
  useParams,
  useSearchParams,
} from "react-router-dom";
import { admin, useList } from "@/api/events";
import { api } from "@/api/resources";
import type {
  RoleInput,
  UserRole,
  PermissionCapability,
} from "@/types/api.generated";
import { PagePanel, EditorFooter } from "@/components/page-panel";
import { ListToolbar } from "@/components/list-toolbar";
import {
  TextField,
  ReloadNotice,
  TextareaField,
  CheckField,
  Section,
  FieldHelp,
  Notice,
} from "@/components/forms";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Skeleton } from "@/components/ui/skeleton";
import { usePermissions } from "@/components/permissions";
import { useAdminEdit } from "../hooks/use-admin-edit";
import { useEditableResource } from "../hooks/use-editable-resource";
export default function RoleEditor() {
  const { roleId } = useParams();
  const [query] = useSearchParams();
  const roles = useList("roles"),
    catalog = useList("permissions");
  const role = roles.find((r) => r.id === roleId);
  if (!catalog.length) return <Skeleton className="h-40 w-full" />;
  if (roleId && !role)
    return (
      <Notice>
        角色不存在或已删除。<Link to="/users/roles">返回角色列表</Link>
      </Notice>
    );
  return (
    <Editor
      key={roleId ?? "new"}
      role={role}
      template={
        !roleId ? roles.find((r) => r.id === query.get("copy")) : undefined
      }
      catalog={catalog}
    />
  );
}
function Editor({
  role,
  template,
  catalog,
}: {
  role?: UserRole;
  template?: UserRole;
  catalog: PermissionCapability[];
}) {
  const { can, user } = usePermissions(),
    navigate = useNavigate(),
    id = useId();
  const initial: RoleInput & {
    allocation_policy: UserRole["allocation_policy"];
  } = {
    revision: role?.revision,
    code: role?.code ?? "",
    enabled: (role ?? template)?.enabled ?? true,
    name: (role ?? template)?.name ?? "",
    description: (role ?? template)?.description ?? "",
    permissions:
      (role ?? template)?.permissions ??
      ["board.use", "rental.request"].filter(can),
    allocation_policy: (role ?? template)?.allocation_policy ??
      user?.allocation_policy ?? {
        max_duration_minutes: 480,
        max_concurrent_sessions: 2,
        min_available_minutes: 30,
        board_types: [],
      },
  };
  const [search, setSearch] = useState("");
  const editable = useEditableResource({
    ...useAdminEdit("roles", role?.id ?? "new", "角色已保存"),
    source: {
      value: {
        ...initial,
        types: initial.allocation_policy.board_types.join(", "),
      },
      revision: role?.revision ?? 0,
    },
    refresh: () => admin.refresh(["roles"]),
    save: async ({ types, ...fields }, baseline) => {
      const value = {
        ...fields,
        allocation_policy: {
          ...fields.allocation_policy,
          board_types: types
            .split(/[,，\n]/)
            .map((v) => v.trim())
            .filter(Boolean),
        },
      };
      if (role)
        await api.updateRole(role.id, {
          ...value,
          revision: baseline.revision,
        });
      else await api.createRole(value);
      return baseline;
    },
    onSaved: () => navigate("/users/roles"),
  });
  const { draft, form, conflict } = editable;
  const readonly = !can("roles.manage"),
    fixed =
      readonly || !!role?.builtin || (!!role && role.id === user?.role_id);
  const selected = new Set(
    draft.permissions.includes("system.admin")
      ? catalog.map((p) => p.code)
      : draft.permissions,
  );
  const patch = (value: Partial<typeof initial>) =>
    form.setValues(value, { shouldDirty: true });
  const policy = (key: keyof UserRole["allocation_policy"], value: unknown) =>
    patch({ allocation_policy: { ...draft.allocation_policy, [key]: value } });
  function choose(codes: string[], checked: boolean) {
    const next = new Set(draft.permissions);
    for (const code of codes.filter(can))
      if (checked) next.add(code);
      else next.delete(code);
    if (checked) {
      let changed = true;
      while (changed) {
        changed = false;
        for (const item of catalog)
          if (next.has(item.code))
            for (const requirement of item.requires)
              if (!next.has(requirement)) {
                next.add(requirement);
                changed = true;
              }
      }
    } else {
      let changed = true;
      while (changed) {
        changed = false;
        for (const item of catalog)
          if (next.has(item.code) && item.requires.some((p) => !next.has(p))) {
            next.delete(item.code);
            changed = true;
          }
      }
    }
    patch({ permissions: [...next].sort() });
  }
  const groups = [...new Set(catalog.map((p) => p.group))];
  const all = catalog.filter((p) => can(p.code)).map((p) => p.code);
  const count = all.filter((p) => selected.has(p)).length;
  return (
    <PagePanel
      toolbar={
        <ListToolbar
          aria-label="角色快捷工具栏"
          count={`${(role ?? template)?.name ?? "创建角色"} · 已选 ${selected.size} 项权限`}
        >
          <TextField
            label="搜索权限"
            value={search}
            onValue={setSearch}
            placeholder="功能、权限名称或说明"
          />
        </ListToolbar>
      }
      footer={
        <EditorFooter
          status={
            role?.builtin
              ? "内置角色权限只读"
              : conflict
                ? "角色已被其他人更新，草稿已保留"
                : readonly
                  ? "只读权限"
                  : editable.dirty
                    ? "尚未保存"
                    : ""
          }
        >
          <Button variant="outline" asChild>
            <Link to="/users/roles">取消</Link>
          </Button>
          {!readonly && (
            <Button
              form={id}
              type="submit"
              disabled={editable.saving || conflict}
            >
              {editable.saving ? "保存中…" : "保存角色"}
            </Button>
          )}
        </EditorFooter>
      }
    >
      {conflict && (
        <ReloadNotice onReload={editable.reload}>
          角色配置已更新，草稿已保留。
        </ReloadNotice>
      )}
      <form
        id={id}
        onSubmit={(event) => {
          event.preventDefault();
          if (!readonly) void editable.submit();
        }}
      >
        <fieldset disabled={readonly || editable.saving}>
          <Section title="角色信息">
            <TextField
              label="角色编码"
              required
              minLength={3}
              maxLength={64}
              pattern="[a-z][a-z0-9_-]{2,63}"
              disabled={!!role}
              value={draft.code}
              onValue={(code) => patch({ code })}
              placeholder="3–64 位小写字母、数字、_ 或 -，以字母开头；创建后不可修改"
              autoComplete="off"
            />
            <TextField
              label="角色名称"
              maxLength={80}
              required
              value={draft.name}
              onValue={(name) => patch({ name })}
            />
            <TextareaField
              label="说明"
              maxLength={500}
              value={draft.description}
              onValue={(description) => patch({ description })}
            />
            <CheckField
              label="启用角色"
              disabled={fixed}
              checked={draft.enabled}
              onChange={(enabled) => patch({ enabled })}
            />
          </Section>
        </fieldset>
        <Section
          title="角色权限"
          hint="依赖的查看权限会随操作权限一同开启；移除前置权限会一并移除依赖项。"
        >
          <div className="permission-master">
            <label>
              <Checkbox
                aria-label="全部权限"
                disabled={fixed}
                checked={
                  count === all.length ? true : count ? "indeterminate" : false
                }
                onCheckedChange={(checked) => choose(all, checked === true)}
              />
              全部开启
            </label>
          </div>
          <fieldset
            disabled={fixed || editable.saving}
            className="role-permission-matrix"
          >
            {groups.map((group) => {
              const items = catalog.filter(
                (item) =>
                  item.group === group &&
                  (item.name + item.description + item.code)
                    .toLowerCase()
                    .includes(search.toLowerCase()),
              );
              if (!items.length) return null;
              const active = items.filter((item) =>
                selected.has(item.code),
              ).length;
              return (
                <section className="role-permission-row" key={group}>
                  <div className="role-permission-category">
                    <div>
                      <strong>{group}</strong>
                      <small>
                        {active} / {items.length} 项
                      </small>
                    </div>
                    <Checkbox
                      aria-label={`${group}全部权限`}
                      checked={
                        active === items.length
                          ? true
                          : active
                            ? "indeterminate"
                            : false
                      }
                      onCheckedChange={(checked) =>
                        choose(
                          items.map((p) => p.code),
                          checked === true,
                        )
                      }
                    />
                  </div>
                  <div className="role-permission-options">
                    {items.map((item) => (
                      <div key={item.code} className="role-permission-option">
                        <Checkbox
                          id={`permission-${item.code}`}
                          aria-label={item.name}
                          disabled={!can(item.code)}
                          checked={selected.has(item.code)}
                          onCheckedChange={(checked) =>
                            choose([item.code], checked === true)
                          }
                        />
                        <label htmlFor={`permission-${item.code}`}>
                          <strong>{item.name}</strong>
                        </label>
                        <FieldHelp label={item.name}>
                          {item.description}
                        </FieldHelp>
                      </div>
                    ))}
                  </div>
                </section>
              );
            })}
          </fieldset>
          {draft.permissions.includes("board.instant") &&
            !draft.permissions.includes("system.admin") && (
              <fieldset
                className="role-permission-limits"
                disabled={fixed || editable.saving}
              >
                <Section title="免审批使用权限参数">
                  <TextField
                    label="单次最长使用（分钟）"
                    type="number"
                    min={1}
                    max={1440}
                    required
                    value={draft.allocation_policy.max_duration_minutes}
                    onValue={(v) => policy("max_duration_minutes", Number(v))}
                    placeholder="1–1440 分钟"
                  />
                  <TextField
                    label="每用户同板型并发设备数"
                    type="number"
                    min={1}
                    max={16}
                    required
                    value={draft.allocation_policy.max_concurrent_sessions}
                    onValue={(v) =>
                      policy("max_concurrent_sessions", Number(v))
                    }
                    placeholder="1–16 台"
                  />
                  <TextField
                    label="单次最短申请（分钟）"
                    type="number"
                    min={1}
                    max={draft.allocation_policy.max_duration_minutes}
                    required
                    value={draft.allocation_policy.min_available_minutes}
                    onValue={(v) => policy("min_available_minutes", Number(v))}
                    hint="申请短于此时长则转人工审核"
                  />
                  <TextareaField
                    label="可用板型范围"
                    value={draft.types}
                    onValue={(types) =>
                      form.setValue("types", types, { shouldDirty: true })
                    }
                    placeholder="用逗号或换行分隔；留空允许所有允许自动审批的设备。"
                  />
                </Section>
              </fieldset>
            )}
        </Section>
      </form>
    </PagePanel>
  );
}
