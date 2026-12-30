import { Link } from "react-router-dom";
import { ArrowRight } from "lucide-react";
import { AuthLegal } from "@/components/auth-legal";
import { MessageToast } from "@/components/message-toast";
import {
  AccountPasswordField,
  FieldTitle,
  TextField,
} from "@/components/forms";
import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { HumanVerification } from "@/components/human-verification";
import { Button } from "@/components/ui/button";
import {
  canVisitRegistrationStep,
  normalizeRegistrationEmail,
} from "../registration-flow";
import {
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
  DialogDescription,
  DialogBody,
} from "@/components/ui/dialog";
import { useRegistration } from "./use-registration";

export function RegistrationForm() {
  const {
    step,
    email,
    setEmail,
    code,
    setCode,
    challenge,
    setChallenge,
    resendOpen,
    setResendOpen,
    resendProof,
    setResendProof,
    resendRefreshKey,
    username,
    setUsername,
    displayName,
    setDisplayName,
    password,
    setPassword,
    confirmation,
    setConfirmation,
    accepted,
    setAccepted,
    setProof,
    refreshKey,
    busy,
    error,
    setError,
    config,
    emailCodeId,
    emailRequired,
    remaining,
    form,
    heading,
    progress,
    needsProof,
    hasProof,
    steps,
    titles,
    visit,
    resend,
    submit,
  } = useRegistration();
  return (
    <>
      <form ref={form} className="auth-card" onSubmit={submit} aria-busy={busy}>
        <div>
          <h2 ref={heading} tabIndex={-1} className="outline-none">
            {titles[step]}
          </h2>
          <p>
            {step === 1
              ? "先填写用于登录与找回密码的邮箱。"
              : step === 2
                ? `请输入发送至 ${email} 的验证码。`
                : "设置账号信息，完成注册。"}
          </p>
        </div>
        <ol className="registration-steps" aria-label="注册进度">
          {steps.map((target, index) => (
            <li
              key={target}
              aria-current={step === target ? "step" : undefined}
            >
              <Button
                type="button"
                variant={step === target ? "secondary" : "ghost"}
                disabled={
                  busy ||
                  !canVisitRegistrationStep(
                    target,
                    emailRequired,
                    email,
                    code,
                    challenge,
                  )
                }
                onClick={() => visit(target)}
              >
                {index + 1}. {titles[target]}
              </Button>
            </li>
          ))}
        </ol>
        {!config.allow_registration && (
          <MessageToast
            kind="warning"
            message="当前站点未开放注册，请联系管理员。"
          />
        )}
        <fieldset
          disabled={busy || !config.allow_registration}
          className="registration-fields"
        >
          {step === 1 && (
            <TextField
              label="邮箱"
              type="email"
              required
              maxLength={320}
              autoComplete="email"
              value={email}
              onValue={(value) => {
                setEmail(value);
                setError("");
                if (
                  challenge &&
                  normalizeRegistrationEmail(value) !== challenge.email
                ) {
                  setChallenge(undefined);
                  setCode("");
                }
              }}
              placeholder="you@company.com"
            />
          )}
          {step === 2 && (
            <>
              <Field>
                <FieldTitle label="邮箱验证码" htmlFor={emailCodeId} />
                <div className="input-action">
                  <Input
                    id={emailCodeId}
                    placeholder="请输入邮箱验证码"
                    required={emailRequired}
                    inputMode="numeric"
                    autoComplete="one-time-code"
                    maxLength={6}
                    pattern={emailRequired ? "[0-9]{6}" : undefined}
                    value={code}
                    onChange={(event) => {
                      setCode(
                        event.target.value.replace(/\D/g, "").slice(0, 6),
                      );
                      setChallenge((current) =>
                        current ? { ...current, verifiedCode: "" } : current,
                      );
                      setError("");
                    }}
                    disabled={!progress.active}
                  />
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    disabled={remaining > 0}
                    aria-label={
                      remaining
                        ? `${remaining} 秒后可重新发送邮箱验证码`
                        : "重新发送邮箱验证码"
                    }
                    onClick={() => {
                      setResendProof(undefined);
                      setResendOpen(true);
                      setError("");
                    }}
                  >
                    {remaining ? `${remaining} 秒后重发` : "重新发送"}
                  </Button>
                </div>
              </Field>
              {!emailRequired ? (
                <p>站点已取消邮箱验证，可以继续设置账号。</p>
              ) : (
                !progress.active && <p>验证码已过期或失效，请重新发送。</p>
              )}
            </>
          )}
          {step === 3 && (
            <>
              <p>注册邮箱：{normalizeRegistrationEmail(email)}</p>
              {emailRequired && !progress.verified && (
                <p>
                  注册现在要求验证邮箱，请返回第一步完成验证；已填写的账号信息会保留。
                </p>
              )}
              <TextField
                label="用户名"
                required
                minLength={3}
                maxLength={40}
                pattern="[A-Za-z0-9][A-Za-z0-9_-]{2,39}"
                autoComplete="username"
                placeholder="3–40 位字母、数字、_ 或 -"
                value={username}
                onValue={setUsername}
              />
              <TextField
                label="显示名称"
                maxLength={120}
                value={displayName}
                onValue={setDisplayName}
              />
              <AccountPasswordField
                label="密码"
                required
                minLength={8}
                maxLength={1024}
                autoComplete="new-password"
                value={password}
                onValue={setPassword}
              />
              <AccountPasswordField
                label="确认密码"
                required
                minLength={8}
                maxLength={1024}
                autoComplete="new-password"
                value={confirmation}
                onValue={setConfirmation}
              />
            </>
          )}
          {needsProof && (
            <HumanVerification
              action={emailRequired ? "registration_email" : "register"}
              refreshKey={refreshKey}
              onChange={setProof}
              disabled={busy}
            />
          )}
          <AuthLegal
            accepted={accepted}
            onChange={setAccepted}
            disabled={busy}
          />
        </fieldset>
        {error && <MessageToast message={error} />}
        <Button
          className="auth-submit"
          type="submit"
          disabled={
            busy ||
            !config.allow_registration ||
            !accepted ||
            (needsProof && !hasProof) ||
            (step === 1 && needsProof && remaining > 0) ||
            (step === 2 &&
              emailRequired &&
              (!progress.active || !/^\d{6}$/.test(code))) ||
            (step === 3 && emailRequired && !progress.verified)
          }
        >
          {busy
            ? "处理中…"
            : step === 1
              ? needsProof
                ? remaining
                  ? `${remaining} 秒后可发送`
                  : "下一步：发送验证码"
                : "下一步"
              : step === 2
                ? emailRequired
                  ? "验证邮箱并继续"
                  : "下一步"
                : "创建账号"}
          <ArrowRight size={15} />
        </Button>
        {step !== 1 && (
          <Button
            type="button"
            variant="ghost"
            disabled={busy}
            onClick={() =>
              visit(step === 3 && emailRequired && progress.active ? 2 : 1)
            }
          >
            上一步
          </Button>
        )}
        <Link className="auth-switch" to="/login">
          已有账号？返回登录
        </Link>
      </form>
      <Dialog
        open={resendOpen}
        onOpenChange={(open) => {
          if (!busy) setResendOpen(open);
        }}
      >
        <DialogContent>
          <DialogHeader>
            <DialogTitle>重新发送验证码</DialogTitle>
            <DialogDescription>
              邮件将发送至 {normalizeRegistrationEmail(email)}
              ；请先完成人机验证。
            </DialogDescription>
          </DialogHeader>
          <DialogBody>
            <form onSubmit={resend}>
              <HumanVerification
                action="registration_email"
                refreshKey={resendRefreshKey}
                onChange={setResendProof}
                disabled={busy}
              />
              <Button
                type="submit"
                disabled={
                  busy ||
                  !accepted ||
                  remaining > 0 ||
                  !resendProof?.captcha_code
                }
              >
                {busy
                  ? "发送中…"
                  : remaining > 0
                    ? `${remaining} 秒后可重新发送`
                    : "重新发送邮件"}
              </Button>
            </form>
          </DialogBody>
        </DialogContent>
      </Dialog>
    </>
  );
}
