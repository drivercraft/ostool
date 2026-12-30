import { useForm, useController } from "react-hook-form";
import { MessageToast } from "@/components/message-toast";
import { useEffect, useId, useState } from "react";
import { api } from "@/api/resources";
import { useVerificationStatus } from "@/api/events";
import {
  Dialog,
  DialogContent,
  DialogHeader,
  DialogBody,
  DialogTitle,
  DialogDescription,
  DialogFooter,
} from "./ui/dialog";
import { Button } from "./ui/button";
import { AccountPasswordField, TextField } from "./forms";
type Pending = { resolve: () => void; reject: (error: Error) => void };
export function SecurityVerification() {
  const [pending, setPending] = useState<Pending>();
  useEffect(() => {
    const receive = (event: Event) =>
      setPending((event as CustomEvent<Pending>).detail);
    window.addEventListener("ostool:step-up", receive);
    return () => window.removeEventListener("ostool:step-up", receive);
  }, []);
  useEffect(
    () => () => pending?.reject(new Error("已取消身份验证")),
    [pending],
  );
  return pending ? (
    <VerificationDialog pending={pending} close={() => setPending(undefined)} />
  ) : null;
}

function VerificationDialog({
  pending,
  close,
}: {
  pending: Pending;
  close: () => void;
}) {
  const formId = useId();
  const { status, error: loadError } = useVerificationStatus();
  const [error, setError] = useState("");
  const {
    control,
    handleSubmit,
    formState: { isSubmitting: busy },
  } = useForm({ defaultValues: { password: "", code: "" } });
  const {
    field: { value: password, onChange: setPassword },
  } = useController({ control, name: "password" });
  const {
    field: { value: code, onChange: setCode },
  } = useController({ control, name: "code" });
  function cancel() {
    if (!busy) close();
  }
  const submit = handleSubmit(async () => {
    setError("");
    try {
      await api.stepUp(password, code);
      pending.resolve();
      close();
    } catch (e) {
      setError(e instanceof Error ? e.message : "验证失败");
    }
  });
  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open) cancel();
      }}
    >
      <DialogContent>
        <DialogHeader>
          <DialogTitle>验证当前身份</DialogTitle>
        </DialogHeader>
        <DialogBody>
          <DialogDescription>
            验证通过后，当前登录会话可在三分钟内执行敏感操作。
          </DialogDescription>
          <form id={formId} onSubmit={submit} className="security-form">
            <AccountPasswordField
              label="当前密码"
              autoComplete="current-password"
              value={password}
              onValue={setPassword}
              maxLength={1024}
              required
            />
            {status?.enabled && (
              <TextField
                label="验证码或恢复码"
                autoComplete="one-time-code"
                value={code}
                onValue={setCode}
                maxLength={128}
                required
              />
            )}
            {(error || loadError) && (
              <MessageToast message={error || loadError!} />
            )}
          </form>
        </DialogBody>
        <DialogFooter>
          <Button
            type="button"
            variant="outline"
            disabled={busy}
            onClick={cancel}
          >
            取消
          </Button>
          <Button type="submit" form={formId} disabled={busy || !status}>
            {busy ? "验证中…" : "验证身份"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
