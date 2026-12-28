import { useForm, useController } from "react-hook-form";
import { useEffect, useId, useRef, useState } from "react";
import { useNavigate, useLocation } from "react-router-dom";
import { api } from "@/api/resources";
import { ApiRequestError } from "@/api/transport/http";
import { notifyAuthChanged } from "@/auth-session";
import { type HumanProof } from "@/types/api.generated";
import { safeWebsiteRedirect } from "@/auth-session";
import { useEdition } from "@/edition";
import { useSiteSettings } from "@/components/site-settings";
import { useCountdown } from "@/components/security-hooks";
import {
  createRegistrationChallenge,
  canVisitRegistrationStep,
  normalizeRegistrationEmail,
  registrationProgress,
  type RegistrationChallenge,
  type RegistrationStep,
} from "../registration-flow";

const cooldownKey = "ostool.registration.email-cooldown";
export function useRegistration() {
  const config = useEdition(),
    site = useSiteSettings(),
    navigate = useNavigate(),
    location = useLocation();
  const emailCodeId = useId();
  const emailRequired = config.registration_email_verification;
  const [step, setStep] = useState<RegistrationStep>(1);
  const {
    control,
    handleSubmit,
    formState: { isSubmitting: busy },
  } = useForm({
    defaultValues: {
      email: "",
      code: "",
      username: "",
      displayName: "",
      password: "",
      confirmation: "",
      accepted: false,
    },
  });
  const {
    field: { value: email, onChange: setEmail },
  } = useController({ control, name: "email" });
  const {
    field: { value: code, onChange: setCode },
  } = useController({ control, name: "code" });
  const {
    field: { value: username, onChange: setUsername },
  } = useController({ control, name: "username" });
  const {
    field: { value: displayName, onChange: setDisplayName },
  } = useController({ control, name: "displayName" });
  const {
    field: { value: password, onChange: setPassword },
  } = useController({ control, name: "password" });
  const {
    field: { value: confirmation, onChange: setConfirmation },
  } = useController({ control, name: "confirmation" });
  const {
    field: { value: accepted, onChange: setAccepted },
  } = useController({ control, name: "accepted" });
  const [challenge, setChallenge] = useState<RegistrationChallenge>();
  const [resendOpen, setResendOpen] = useState(false);
  const [resendProof, setResendProof] = useState<HumanProof>();
  const [resendRefreshKey, setResendRefreshKey] = useState(0);
  const [until, setUntil] = useState(() => {
    try {
      return Number(sessionStorage.getItem(cooldownKey)) || 0;
    } catch {
      return 0;
    }
  });
  const remaining = useCountdown(until);
  const [proof, setProof] = useState<HumanProof>();
  const [refreshKey, setRefreshKey] = useState(0);
  const [error, setError] = useState("");
  const form = useRef<HTMLFormElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const progress = registrationProgress(email, code, challenge);
  const needsProof = emailRequired
    ? step === 1 && !progress.active
    : step === 3;
  const hasProof = !!proof?.captcha_code;
  const steps: RegistrationStep[] = emailRequired ? [1, 2, 3] : [1, 3];
  const titles = { 1: "填写邮箱", 2: "验证邮箱", 3: "设置账号" };
  function cooldown(seconds: number) {
    const value = Date.now() + seconds * 1000;
    setUntil(value);
    try {
      sessionStorage.setItem(cooldownKey, String(value));
    } catch {
      /* Storage may be disabled. */
    }
  }
  useEffect(() => {
    void setAccepted(false);
  }, [site.terms_version, site.privacy_version]);
  useEffect(() => {
    heading.current?.focus();
  }, [step]);
  useEffect(() => {
    if (!emailRequired || !challenge?.expiresAt) return;
    const timer = window.setTimeout(
      () => {
        setChallenge((current) =>
          current ? { ...current, expiresAt: 0, verifiedCode: "" } : current,
        );
        setCode("");
        setStep((current) => (current === 1 ? 1 : 2));
        setError("邮箱验证码已过期，请重新发送。");
      },
      Math.max(0, challenge.expiresAt - Date.now()),
    );
    return () => window.clearTimeout(timer);
  }, [challenge, emailRequired]);
  function visit(target: RegistrationStep) {
    if (
      busy ||
      !canVisitRegistrationStep(target, emailRequired, email, code, challenge)
    )
      return;
    if (step === 1 && target !== 1 && !form.current?.reportValidity()) return;
    setStep(target);
    setError("");
  }
  function handleUsedEmail(failure: unknown) {
    if (
      !(failure instanceof ApiRequestError) ||
      failure.code !== "registration_email_used"
    )
      return;
    setChallenge(undefined);
    setCode("");
    setResendOpen(false);
    setStep(1);
  }
  async function sendEmail(verification: HumanProof) {
    const result = await api.emailCode(
      normalizeRegistrationEmail(email),
      "register",
      verification,
    );
    setChallenge(createRegistrationChallenge(email, result));
    setCode("");
    cooldown(result.resend_after);
    setStep(2);
  }
  const resend = (event: React.FormEvent) => {
    event.stopPropagation();
    return handleSubmit(async () => {
      if (
        busy ||
        !config.allow_registration ||
        !accepted ||
        Date.now() < until ||
        !resendProof?.captcha_code
      )
        return;
      setError("");
      try {
        await sendEmail(resendProof);
        setResendOpen(false);
      } catch (failure) {
        handleUsedEmail(failure);
        setError(
          failure instanceof Error ? failure.message : "发送失败，请重试",
        );
        if (failure instanceof ApiRequestError && failure.status === 429)
          cooldown(failure.retryAfterSeconds ?? 60);
      } finally {
        setResendProof(undefined);
        setResendRefreshKey((value) => value + 1);
      }
    })(event);
  };
  const submit = handleSubmit(async () => {
    if (busy || !config.allow_registration) return;
    if (!accepted) {
      setError("请阅读并同意用户协议和隐私政策");
      return;
    }
    setError("");
    try {
      if (step === 1) {
        if (!emailRequired) {
          setStep(3);
          return;
        }
        if (registrationProgress(email, code, challenge).active) {
          setStep(2);
          return;
        }
        if (Date.now() < until) throw new Error("请等待重发冷却结束后再发送。");
        try {
          await sendEmail(proof ?? {});
        } finally {
          setProof(undefined);
          setRefreshKey((v) => v + 1);
        }
        return;
      }
      if (
        emailRequired &&
        (!registrationProgress(email, code, challenge).active || !challenge)
      ) {
        setStep(2);
        throw new Error("邮箱验证码已失效，请重新发送。");
      }
      if (step === 2 && !emailRequired) {
        setStep(3);
        return;
      }
      if (step === 2 && challenge) {
        if (!/^\d{6}$/.test(code)) throw new Error("请输入 6 位邮箱验证码。");
        await api.verifyRegistrationEmail(
          challenge.email,
          challenge.challenge_id,
          code,
        );
        if (!registrationProgress(email, code, challenge).active)
          throw new Error("邮箱验证码已过期，请重新发送。");
        setChallenge({ ...challenge, verifiedCode: code });
        setStep(3);
        return;
      }
      if (
        emailRequired &&
        !registrationProgress(email, code, challenge).verified
      ) {
        setStep(2);
        throw new Error("请先验证邮箱。");
      }
      if (password !== confirmation) throw new Error("两次输入的密码不一致");
      if (
        Array.from(password).length < 8 ||
        new TextEncoder().encode(password).length > 1024
      )
        throw new Error("密码需要至少 8 个字符，且不超过 1024 字节");
      await api.register(
        username,
        normalizeRegistrationEmail(email),
        password,
        displayName,
        emailRequired ? {} : (proof ?? {}),
        emailRequired && challenge
          ? { id: challenge.challenge_id, code }
          : undefined,
        {
          accepted,
          terms_version: site.terms_version,
          privacy_version: site.privacy_version,
        },
      );
      setPassword("");
      setConfirmation("");
      notifyAuthChanged();
      navigate(
        safeWebsiteRedirect(
          new URLSearchParams(location.search).get("redirect"),
        ),
      );
    } catch (failure) {
      handleUsedEmail(failure);
      setError(failure instanceof Error ? failure.message : "注册失败，请重试");
      if (failure instanceof ApiRequestError) {
        if (failure.code === "registration_email_invalid") {
          setChallenge((current) =>
            current ? { ...current, verifiedCode: "" } : current,
          );
          setStep(2);
        }
        if (failure.code === "legal_changed") setAccepted(false);
        if (failure.status === 429 && step === 1)
          cooldown(failure.retryAfterSeconds ?? 60);
      }
      if (!emailRequired && step === 3) {
        setProof(undefined);
        setRefreshKey((v) => v + 1);
      }
    }
  });
  return {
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
  };
}
