import { useState, type FormEvent } from "react";
import { api } from "@/api/resources";
import { type AuthUser } from "@/types/api.generated";
import { Button } from "@/components/ui/button";
import {
  AccountPasswordField,
  TextField,
  useAction,
  Section,
} from "@/components/forms";
import { Heading } from "./layout";

export function Profile({ user }: { user: AuthUser }) {
  const [email, setEmail] = useState(user.email),
    [name, setName] = useState(user.display_name ?? ""),
    [password, setPassword] = useState("");
  const task = useAction();
  async function save(e: FormEvent) {
    e.preventDefault();
    if (
      await task.run(
        () =>
          api.updateProfile({
            email,
            display_name: name,
            current_password: password || undefined,
          }),
        "个人资料已保存",
      )
    )
      setPassword("");
  }
  return (
    <>
      <Heading title="基本信息" text="管理对外显示的名称和登录邮箱。" />
      <form className="member-card member-form" onSubmit={save}>
        <Section title="个人资料" columns={2}>
          <TextField label="用户名" value={user.username} readOnly hint="" />
          <TextField
            label="显示名称"
            value={name}
            onValue={setName}
            maxLength={120}
          />
          <TextField
            label="邮箱"
            type="email"
            required
            value={email}
            onValue={setEmail}
            autoComplete="email"
          />
          {email !== user.email && (
            <AccountPasswordField
              label="当前密码（修改邮箱时必填）"
              required
              maxLength={1024}
              value={password}
              onValue={setPassword}
              autoComplete="current-password"
            />
          )}
        </Section>
        <div className="member-form-actions">
          <Button disabled={task.pending}>保存资料</Button>
          <Button
            type="button"
            variant="outline"
            onClick={() => {
              setEmail(user.email);
              setName(user.display_name ?? "");
              setPassword("");
            }}
          >
            取消修改
          </Button>
        </div>
      </form>
    </>
  );
}
