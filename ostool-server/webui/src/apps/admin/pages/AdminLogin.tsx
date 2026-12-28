import { MessageToast } from "@/components/message-toast";
import { firstPage } from "../lab-routes";
import { hasPermission } from "@/components/permissions";
import { AuthLegal } from "@/components/auth-legal";
import { useSiteSettings } from "@/components/site-settings";
import { useEffect, useState } from "react";
import {
  CircuitBoard,
  ArrowRight,
  ShieldCheck,
  CalendarClock,
  ScrollText,
} from "lucide-react";
import { api } from "@/api/resources";
import { notifyAuthChanged } from "@/auth-session";
import { HumanVerification } from "@/components/human-verification";
import { safeAdminRedirect } from "@/auth-session";
import { ThemeMenu } from "@/components/theme-menu";
import { Button } from "@/components/ui/button";
import { AccountPasswordField, TextField } from "@/components/forms";
import { useLoginFlow } from "@/apps/auth/use-login-flow";

export default function AdminLogin() {
  const { settings, terms_version, privacy_version } = useSiteSettings();
  const [accepted, setAccepted] = useState(false);
  useEffect(() => setAccepted(false), [terms_version, privacy_version]);
  const [error, setError] = useState("");
  const flow = useLoginFlow({
    login: api.adminLogin,
    onAuthenticated: async () => {
      notifyAuthChanged();
      const user = await api.me();
      const redirect = new URLSearchParams(window.location.search).get(
        "redirect",
      );
      const allowed = (permission: string) =>
        hasPermission(user, undefined, permission);
      const target = safeAdminRedirect(redirect);
      window.location.replace(
        target === "/qcl/overview" && !allowed("dashboard.read")
          ? "/qcl" + firstPage(allowed)
          : target,
      );
    },
    onError: (failure) =>
      setError(failure instanceof Error ? failure.message : "后台登录失败"),
  });
  const {
    email,
    setEmail,
    password,
    setPassword,
    proof,
    setProof,
    refreshKey,
    challenge,
    otp: code,
    setOtp: setCode,
    busy,
  } = flow;
  useEffect(() => {
    document.title = "后台登录 · " + settings.name;
  }, [settings.name]);
  return (
    <div className="auth-page auth-page-split auth-page-fullscreen admin-login-page">
      <main className="auth-shell">
        <aside className="auth-aside" aria-label="后台介绍">
          <a href="/qcl/login" className="auth-brand">
            <span className="logo-mark">
              {settings.logo_url ? (
                <img
                  src={settings.logo_url}
                  alt=""
                  className="size-full object-contain"
                />
              ) : (
                <CircuitBoard size={19} />
              )}
            </span>
            <strong>{settings.short_name}</strong>
            <span>{settings.tagline}</span>
          </a>
          <div className="auth-aside-copy">
            <span className="section-label">HARDWARE MANAGEMENT WORKSPACE</span>
            <h1>
              让每一台设备，<em>有序服务研发。</em>
            </h1>
            <p>
              集中管理设备、使用时段与访问权限，让团队协作和运行维护清晰可控。
            </p>
            <div className="auth-aside-points">
              <div>
                <CircuitBoard />
                <span>
                  <strong>设备管理</strong>
                  <small>管理设备配置，查看连接与运行状态。</small>
                </span>
              </div>
              <div>
                <CalendarClock />
                <span>
                  <strong>使用安排</strong>
                  <small>分配租赁时段，追踪设备使用记录。</small>
                </span>
              </div>
              <div>
                <ScrollText />
                <span>
                  <strong>安全追溯</strong>
                  <small>维护账号权限，查询操作审计日志。</small>
                </span>
              </div>
            </div>
          </div>
          <div className="auth-aside-footer">
            <span>{settings.name}</span>
            <a href="/docs">
              阅读文档 <ArrowRight size={16} />
            </a>
          </div>
        </aside>
        <section className="auth-form-pane" aria-label="后台登录">
          <div className="auth-page-tools">
            <span className="auth-mobile-brand">
              <a href="/qcl/login" className="auth-brand">
                <span className="logo-mark">
                  {settings.logo_url ? (
                    <img
                      src={settings.logo_url}
                      alt=""
                      className="size-full object-contain"
                    />
                  ) : (
                    <CircuitBoard size={19} />
                  )}
                </span>
                <strong>{settings.short_name}</strong>
                <span>{settings.tagline}</span>
              </a>
            </span>
            <a href="/">返回首页</a>
            <ThemeMenu label="切换后台主题" />
          </div>
          <div className="auth-form-scroll">
            <form
              className="auth-card admin-login-card"
              onSubmit={(event) => {
                setError("");
                void flow.submit(event, accepted);
              }}
            >
              <div className="auth-card-heading">
                <span className="auth-card-icon" aria-hidden="true">
                  <ShieldCheck size={25} />
                </span>
                <h1>管理后台登录</h1>
              </div>
              <p>使用管理员账号登录开发板管理后台。</p>
              {!challenge ? (
                <>
                  <TextField
                    label="账号"
                    type="text"
                    autoComplete="username"
                    placeholder="输入用户名或邮箱"
                    hint=""
                    required
                    value={email}
                    onValue={setEmail}
                  />
                  <AccountPasswordField
                    label="密码"
                    autoComplete="current-password"
                    placeholder="输入登录密码"
                    required
                    maxLength={1024}
                    value={password}
                    onValue={setPassword}
                  />
                  <HumanVerification
                    action="admin_login"
                    refreshKey={refreshKey}
                    disabled={busy}
                    onChange={setProof}
                  />
                </>
              ) : (
                <TextField
                  label="验证码或恢复码"
                  placeholder="输入验证码或恢复码"
                  value={code}
                  onValue={setCode}
                  autoComplete="one-time-code"
                  maxLength={128}
                  required
                />
              )}
              {error && <MessageToast message={error} />}
              <AuthLegal
                accepted={accepted}
                onChange={setAccepted}
                disabled={busy}
              />
              <Button
                type="submit"
                disabled={
                  busy || !accepted || (!challenge && !proof?.captcha_code)
                }
              >
                {busy ? "正在登录…" : challenge ? "验证并登录" : "登录"}
                <ArrowRight size={17} />
              </Button>
              {challenge && (
                <Button
                  type="button"
                  variant="outline"
                  onClick={() => {
                    flow.restart();
                  }}
                >
                  重新登录
                </Button>
              )}
              <a href="/password-reset?surface=admin">忘记密码？</a>
              <a className="auth-form-site" href="/">
                返回网站首页
              </a>
            </form>
          </div>
        </section>
      </main>
    </div>
  );
}
