import { useForm, useController } from "react-hook-form";
import { api } from "@/api/resources";
import { type AuthUser } from "@/types/api.generated";
import { Button } from "@/components/ui/button";
import {
  AccountPasswordField,
  TextField,
  runAction,
  Section,
} from "@/components/forms";
import { Heading } from "./layout";

export function Profile({ user }: { user: AuthUser }) {
  const initial = {
    email: user.email,
    display_name: user.display_name ?? "",
    current_password: "",
  };
  const {
    control,
    handleSubmit,
    reset,
    register,
    watch,
    formState: { isSubmitting },
  } = useForm({ defaultValues: initial });
  const { field: password } = useController({
    control,
    name: "current_password",
  });
  const email = watch("email");
  const save = handleSubmit(
    async ({ email, display_name, current_password }) => {
      if (
        await runAction(
          () =>
            api.updateProfile({
              email,
              display_name,
              current_password:
                email !== user.email ? current_password : undefined,
            }),
          "个人资料已保存",
        )
      )
        reset({ email, display_name, current_password: "" });
    },
  );
  return (
    <>
      <Heading title="基本信息" text="管理对外显示的名称和登录邮箱。" />
      <form className="member-card member-form" onSubmit={save}>
        <Section title="个人资料" columns={2}>
          <TextField label="用户名" value={user.username} readOnly hint="" />
          <TextField
            label="显示名称"
            {...register("display_name")}
            disabled={isSubmitting}
            maxLength={120}
          />
          <TextField
            label="邮箱"
            type="email"
            required
            {...register("email")}
            disabled={isSubmitting}
            autoComplete="email"
          />
          {email !== user.email && (
            <AccountPasswordField
              label="当前密码（修改邮箱时必填）"
              required
              maxLength={1024}
              value={password.value}
              onValue={password.onChange}
              disabled={isSubmitting}
              autoComplete="current-password"
            />
          )}
        </Section>
        <div className="member-form-actions">
          <Button disabled={isSubmitting}>保存资料</Button>
          <Button
            type="button"
            variant="outline"
            disabled={isSubmitting}
            onClick={() => reset(initial)}
          >
            取消修改
          </Button>
        </div>
      </form>
    </>
  );
}
