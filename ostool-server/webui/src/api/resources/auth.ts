import type * as Wire from "@/types/api.generated";
import { parseHumanChallenge } from "@/human-verification";
import { authSurface, clearBrowserSession } from "@/auth-session";
import { request, setPublicEdition } from "../transport/http";

let authConfigRequest: Promise<Wire.AuthConfig> | undefined;
export const auth = {
  authConfig() {
    // StrictMode mounts effects twice; share the in-flight bootstrap request.
    return (authConfigRequest ??= request<Wire.AuthConfig>(
      "/api/v1/auth/config",
    )
      .then((config) => {
        setPublicEdition(config.enabled);
        return config;
      })
      .finally(() => {
        authConfigRequest = undefined;
      }));
  },
  async logout() {
    try {
      await fetch("/api/v1/auth/logout", {
        method: "POST",
        credentials: "same-origin",
        headers: { "x-ostool-surface": authSurface() },
      });
    } finally {
      clearBrowserSession();
    }
  },
  adminLogin(email: string, password: string, verification: Wire.HumanProof) {
    return request<Wire.LoginResult>("/api/v1/admin/auth/login", {
      method: "POST",
      bodyJson: { email, password, verification } satisfies Wire.LoginRequest,
      invalidates: [],
    });
  },
  login(email: string, password: string, verification: Wire.HumanProof) {
    return request<Wire.LoginResult>("/api/v1/auth/login", {
      method: "POST",
      bodyJson: { email, password, verification } satisfies Wire.LoginRequest,
      invalidates: [],
    });
  },
  register(
    username: string,
    email: string,
    password: string,
    displayName: string,
    verification: Wire.HumanProof,
    emailChallenge?: { id: string; code: string },
    legal?: Wire.LegalConsent,
  ) {
    return request<Wire.LoginResult>("/api/v1/auth/register", {
      method: "POST",
      bodyJson: {
        username,
        email,
        password,
        display_name: displayName || null,
        legal,
        verification,
        email_challenge_id: emailChallenge?.id,
        email_code: emailChallenge?.code,
      } satisfies Wire.RegisterRequest,
      invalidates: [],
    });
  },
  async captcha(action: Exclude<Wire.HumanAction, "configuration_test">) {
    return parseHumanChallenge(
      await request<unknown>(`/api/v1/auth/captcha?action=${action}`),
      action,
    );
  },
  async configurationCaptcha() {
    return parseHumanChallenge(
      await request<unknown>("/api/v1/admin/account-settings/captcha"),
      "configuration_test",
    );
  },
  verifyConfigurationCaptcha(verification: Wire.HumanProof) {
    return request<Wire.VerificationResult>(
      "/api/v1/admin/account-settings/captcha/verify",
      {
        method: "POST",
        bodyJson: verification,
        invalidates: ["account_settings", "security"],
      },
    );
  },
  verifyMfa(challenge_id: string, code: string) {
    return request<Wire.LoginResult>("/api/v1/auth/mfa/verify", {
      method: "POST",
      bodyJson: { challenge_id, code } satisfies Wire.MfaLogin,
      invalidates: ["security", "profile"],
    });
  },
  stepUp(password: string, code: string) {
    return request<void>("/api/v1/auth/step-up", {
      method: "POST",
      bodyJson: { password, code } satisfies Wire.StepUp,
      invalidates: [],
    });
  },
  securityStatus() {
    return request<Wire.SecurityStatus>("/api/v1/auth/security");
  },
  enrollMfa() {
    return request<Wire.MfaEnrollment>("/api/v1/auth/security/enrollment", {
      method: "POST",
      invalidates: ["security", "profile"],
    });
  },
  confirmMfa(challenge_id: string, code: string) {
    return request<Wire.RecoveryCodes>("/api/v1/auth/security/confirm", {
      method: "POST",
      bodyJson: { challenge_id, code } satisfies Wire.Confirmation,
      invalidates: ["security", "profile"],
    });
  },
  disableMfa() {
    return request<void>("/api/v1/auth/security/mfa", {
      method: "DELETE",
      invalidates: ["security", "profile"],
    });
  },
  regenerateRecoveryCodes() {
    return request<Wire.RecoveryCodes>("/api/v1/auth/security/recovery-codes", {
      method: "POST",
      invalidates: ["security", "profile"],
    });
  },
  revokeSession(id: string) {
    return request<Wire.RevokedSession>(
      `/api/v1/auth/security/sessions/${id}`,
      { method: "DELETE", invalidates: ["security", "security_sessions"] },
    );
  },
  revokeOtherSessions() {
    return request<void>("/api/v1/auth/security/sessions/others", {
      method: "POST",
      invalidates: ["security", "security_sessions"],
    });
  },
  emailCode(
    email: string,
    action: "register" | "password_reset",
    verification: Wire.HumanProof,
  ) {
    return request<Wire.EmailChallenge>("/api/v1/auth/email-code", {
      method: "POST",
      bodyJson: { email, action, verification } satisfies Wire.EmailRequest,
      invalidates: ["profile", "security"],
    });
  },
  verifyRegistrationEmail(email: string, challenge_id: string, code: string) {
    return request<Wire.VerificationResult>(
      "/api/v1/auth/registration-email/verify",
      {
        method: "POST",
        bodyJson: {
          email,
          challenge_id,
          code,
        } satisfies Wire.VerifyRegistrationEmail,
        invalidates: ["profile", "security"],
      },
    );
  },
  resetPassword(challenge_id: string, code: string, new_password: string) {
    return request<void>("/api/v1/auth/password-reset", {
      method: "POST",
      bodyJson: {
        challenge_id,
        code,
        new_password,
      } satisfies Wire.ResetRequest,
      invalidates: ["profile", "security"],
    });
  },
  verifyEmailSend() {
    return request<Wire.EmailChallenge>("/api/v1/auth/security/email", {
      method: "POST",
      invalidates: ["security", "profile"],
    });
  },
  verifyEmailConfirm(challenge_id: string, code: string) {
    return request<void>("/api/v1/auth/security/email/confirm", {
      method: "POST",
      bodyJson: { challenge_id, code } satisfies Wire.VerifyEmail,
      invalidates: ["security", "profile"],
    });
  },
};
