import { toast } from "sonner";
import { MessageToast } from "@/components/message-toast";
import { useSiteSettings } from "@/components/site-settings";
import { safeWebsiteRedirect } from "@/auth-session";
import { AuthLegal } from "@/components/auth-legal";
import { Checkbox } from "@/components/ui/checkbox";
import { useEffect, useState } from "react";
import {
  ArrowRight,
  CheckCircle2,
  CircuitBoard,
  ShieldCheck,
} from "lucide-react";
import { Link, useLocation, useNavigate } from "react-router-dom";
import { Logo } from "@/apps/web/components/site-layout";
import { RegistrationForm } from "@/apps/web/components/registration-form";
import { AccountPasswordField, TextField } from "@/components/forms";
import { HumanVerification } from "@/components/human-verification";
import { PasswordReset } from "@/components/password-reset";
import { api } from "@/api/resources";
import { notifyAuthChanged } from "@/auth-session";
import { Button } from "@/components/ui/button";
import { useLoginFlow } from "@/apps/auth/use-login-flow";

export function Login() {
  const navigate = useNavigate();
  const location = useLocation();
  const query = new URLSearchParams(location.search);
  const resetting = location.pathname === "/password-reset";
  const userCode =
    location.pathname === "/login" ? (query.get("user_code") ?? "") : "";
  const [approvedCode, setApprovedCode] = useState("");
  const deviceApproved = !!userCode && approvedCode === userCode;
  const [deviceConfirmed, setDeviceConfirmed] = useState(false);
  useEffect(() => setDeviceConfirmed(false), [userCode]);
  const registering = location.pathname === "/register";
  const legalSite = useSiteSettings();
  const [accepted, setAccepted] = useState(false);
  useEffect(
    () => setAccepted(false),
    [legalSite.terms_version, legalSite.privacy_version, registering, userCode],
  );
  useEffect(() => {
    document.title =
      (resetting
        ? "找回密码"
        : deviceApproved
          ? "登录成功"
          : userCode
            ? "批准 CLI 登录"
            : registering
              ? "注册"
              : "登录") +
      " · " +
      legalSite.settings.name;
  }, [
    resetting,
    deviceApproved,
    registering,
    userCode,
    legalSite.settings.name,
  ]);
  const flow = useLoginFlow({
    login: api.login,
    onAuthenticated: async () => {
      notifyAuthChanged();
      if (userCode) {
        await api.authorizeDevice(userCode);
        setApprovedCode(userCode);
        flow.setPassword("");
        flow.setOtp("");
      } else navigate(safeWebsiteRedirect(query.get("redirect")));
    },
    onError: (error) =>
      toast.error(error instanceof Error ? error.message : "登录失败"),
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
    otp,
    setOtp,
    busy,
  } = flow;
  return (
    <div className="auth-page auth-page-split site-auth-page">
      <main className="auth-shell">
        <aside className="auth-aside" aria-label="平台介绍">
          <Logo light />
          <div className="auth-aside-copy">
            <span className="section-label">YOUR HARDWARE WORKSPACE</span>
            <h1>
              连接每一块开发板，<em>专注下一次创造。</em>
            </h1>
            <p>
              从设备发现到远程调试，让开发资源与团队协作在同一个工作区有序连接。
            </p>
            <div className="auth-aside-points">
              <div>
                <CircuitBoard />
                <span>
                  <strong>设备，一目了然</strong>
                  <small>浏览开发板，找到适合项目的设备。</small>
                </span>
              </div>
              <div>
                <CheckCircle2 />
                <span>
                  <strong>时段，按需安排</strong>
                  <small>查看空闲日历，申请专属使用时段。</small>
                </span>
              </div>
              <div>
                <ShieldCheck />
                <span>
                  <strong>访问，安全有序</strong>
                  <small>管理账号与 CLI 凭据，保持工作连续。</small>
                </span>
              </div>
            </div>
          </div>
          <div className="auth-aside-footer">
            <span>{legalSite.settings.name}</span>
            <Link to="/docs">
              阅读文档 <ArrowRight size={16} />
            </Link>
          </div>
        </aside>
        <section
          className="auth-form-pane"
          aria-label={
            resetting
              ? "找回密码"
              : deviceApproved
                ? "登录成功"
                : registering
                  ? "注册账号"
                  : "用户登录"
          }
        >
          <div className="auth-form-scroll">
            {resetting ? (
              <PasswordReset />
            ) : deviceApproved ? (
              <div
                className="auth-card auth-success-card"
                role="status"
                aria-labelledby="cli-login-success"
                tabIndex={-1}
                ref={(node) => node?.focus()}
              >
                <CheckCircle2
                  className="auth-success-icon"
                  aria-hidden="true"
                />
                <div>
                  <h2 id="cli-login-success">登录成功</h2>
                  <p>设备登录已批准，可以返回 ostool CLI。</p>
                  <p>你可以关闭此页面，回到终端继续操作。</p>
                </div>
              </div>
            ) : registering ? (
              <RegistrationForm />
            ) : (
              <form
                className="auth-card"
                onSubmit={(event) => {
                  if (userCode && !deviceConfirmed) {
                    event.preventDefault();
                    toast.error("请确认由您发起登录，并核对终端验证码。");
                    return;
                  }
                  void flow.submit(event, accepted);
                }}
              >
                <div>
                  <h2>{userCode ? "批准 CLI 登录" : "欢迎回来"}</h2>
                  <p>
                    {userCode
                      ? "确认设备验证码并授权 ostool CLI。"
                      : "登录后进入个人工作台，查看租赁和申请设备。"}
                  </p>
                </div>
                {userCode && (
                  <>
                    <div className="auth-code">
                      <span>设备验证码</span>
                      <code>{userCode}</code>
                    </div>
                    <p className="auth-device-warning">
                      仅批准您刚在自己的终端发起的登录，请核对验证码，不要代他人批准登录链接。
                    </p>
                  </>
                )}
                {!challenge ? (
                  <>
                    <TextField
                      label="账号"
                      required
                      value={email}
                      onValue={setEmail}
                      autoComplete="username"
                      placeholder="输入用户名或邮箱"
                    />
                    <AccountPasswordField
                      label="密码"
                      required
                      maxLength={1024}
                      value={password}
                      onValue={setPassword}
                      autoComplete="current-password"
                      placeholder="输入登录密码"
                    />
                    <HumanVerification
                      action="login"
                      refreshKey={refreshKey}
                      disabled={busy}
                      onChange={setProof}
                    />
                  </>
                ) : (
                  <TextField
                    label="验证码或恢复码"
                    value={otp}
                    onValue={setOtp}
                    autoComplete="one-time-code"
                    maxLength={128}
                    required
                  />
                )}
                {query.get("password_changed") === "1" && (
                  <MessageToast
                    kind="success"
                    message="密码已更新，请使用新密码重新登录。"
                  />
                )}

                <AuthLegal
                  accepted={accepted}
                  onChange={setAccepted}
                  disabled={busy}
                />
                {userCode && (
                  <label className="auth-device-confirmation">
                    <Checkbox
                      checked={deviceConfirmed}
                      onCheckedChange={(value) =>
                        setDeviceConfirmed(value === true)
                      }
                      aria-label="确认由我发起并核对终端验证码"
                    />
                    <span>确认由我发起并核对终端验证码</span>
                  </label>
                )}
                <Button
                  className="auth-submit"
                  type="submit"
                  disabled={
                    busy ||
                    !accepted ||
                    (!!userCode && !deviceConfirmed) ||
                    (!challenge && !proof?.captcha_code)
                  }
                >
                  {busy
                    ? "处理中…"
                    : challenge
                      ? "验证并登录"
                      : userCode
                        ? "登录并批准"
                        : "登录"}{" "}
                  <ArrowRight size={15} />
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
                <div className="flex items-center justify-between gap-2">
                  <Link className="auth-switch" to="/password-reset">
                    忘记密码？
                  </Link>
                  {!userCode && (
                    <Link className="auth-switch" to="/register">
                      还没有账号？免费注册
                    </Link>
                  )}
                </div>
              </form>
            )}
          </div>
        </section>
      </main>
    </div>
  );
}
