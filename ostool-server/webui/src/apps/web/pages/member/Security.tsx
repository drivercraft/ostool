import { useForm, useController } from "react-hook-form";
import { SecuritySettings } from "@/components/security-settings";
import { api } from "@/api/resources";
import { clearBrowserSession } from "@/auth-session";
import { Button } from "@/components/ui/button";
import { AccountPasswordField, runAction, Section } from "@/components/forms";
import { Heading } from "./layout";

export function Security() {
  return (
    <>
      <Heading title="账号安全" text="管理身份验证、邮箱验证和已登录的设备。" />
      <SecuritySettings />
    </>
  );
}
export function Password() {
  const {
    control,
    handleSubmit,
    formState: { isSubmitting: busy },
    reset,
  } = useForm({
    defaultValues: { current: "", password: "", confirmation: "" },
  });
  const {
    field: { value: current, onChange: setCurrent },
  } = useController({ control, name: "current" });
  const {
    field: { value: password, onChange: setPassword },
  } = useController({ control, name: "password" });
  const {
    field: { value: confirmation, onChange: setConfirmation },
  } = useController({ control, name: "confirmation" });
  const save = handleSubmit(async () => {
    await runAction(async () => {
      if (password !== confirmation) throw new Error("两次输入的密码不一致");
      await api.changePassword(current, password);
      reset();
      clearBrowserSession();
      window.location.assign("/login?password_changed=1");
    }, false);
  });
  return (
    <>
      <Heading
        title="修改密码"
        text="设置独立且不重复使用的密码，保护账号与设备访问。"
      />
      <form className="member-card member-form" onSubmit={save}>
        <Section title="登录密码" columns={2}>
          <AccountPasswordField
            disabled={busy}
            label="当前密码"
            required
            maxLength={1024}
            value={current}
            onValue={setCurrent}
            autoComplete="current-password"
            placeholder="输入当前登录密码"
          />
          <AccountPasswordField
            disabled={busy}
            label="新密码"
            required
            minLength={8}
            maxLength={1024}
            value={password}
            onValue={setPassword}
            autoComplete="new-password"
            placeholder="至少 8 个字符，不能包含空白字符"
          />
          <AccountPasswordField
            disabled={busy}
            label="确认新密码"
            required
            minLength={8}
            maxLength={1024}
            value={confirmation}
            onValue={setConfirmation}
            autoComplete="new-password"
            placeholder="再次输入新密码"
          />
        </Section>
        <p className="muted">
          密码至少 8 个字符。修改后所有登录与个人访问令牌失效，需要重新登录。
        </p>
        <div className="member-form-actions">
          <Button disabled={busy}>更新密码</Button>
        </div>
      </form>
    </>
  );
}
