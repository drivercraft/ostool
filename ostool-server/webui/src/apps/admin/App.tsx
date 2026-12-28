import { firstPage, labRoutes } from "./lab-routes";
import { useAdminRoutes, usePageTopics } from "./routes";
import { MessageToast } from "@/components/message-toast";
import { PermissionsProvider, usePermissions } from "@/components/permissions";
import {
  SiteSettingsProvider,
  useSiteSettings,
} from "@/components/site-settings";
import { loginUrl } from "@/auth-session";
import { NotFound } from "@/components/not-found";
import { SecuritySettings } from "@/components/security-settings";
import { PagePanel } from "@/components/page-panel";
import AdminLogin from "./pages/AdminLogin";
import {
  Suspense,
  useEffect,
  useLayoutEffect,
  useState,
  type ReactNode,
} from "react";
import {
  BrowserRouter,
  NavLink,
  Navigate,
  Route,
  Routes,
  useLocation,
} from "react-router-dom";
import {
  LayoutDashboardIcon,
  CircuitBoardIcon,
  MonitorIcon,
  CalendarClockIcon,
  SettingsIcon,
  UserCircleIcon,
  ChevronRightIcon,
  ScrollTextIcon,
} from "lucide-react";
import { EditionProvider, useEdition } from "@/edition";
import { api } from "@/api/resources";
import { type AuthUser } from "@/types/api.generated";
import { ThemeProvider } from "next-themes";
import { AdminTopbar } from "@/apps/admin/components/admin-topbar";
import { admin, useErrors, useResource } from "@/api/events";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { Toaster } from "@/components/ui/sonner";
import { Notice, ListDataLoadingContext } from "@/components/forms";

const groups = [
  ["dashboard", "仪表盘", LayoutDashboardIcon],
  ["boards", "设备管理", CircuitBoardIcon],
  ["sessions", "会话管理", MonitorIcon],
  ["rentals", "租赁管理", CalendarClockIcon],
  ["users", "用户管理", UserCircleIcon],
] as const;

export default function App() {
  return (
    <ThemeProvider
      attribute="class"
      defaultTheme="system"
      enableSystem
      storageKey="ostool.admin.theme"
      nonce={
        document.querySelector<HTMLMetaElement>('meta[name="csp-nonce"]')
          ?.content
      }
      disableTransitionOnChange
    >
      <EditionProvider>
        <SiteSettingsProvider>
          <AdminEntry />
        </SiteSettingsProvider>
      </EditionProvider>
      <Toaster />
    </ThemeProvider>
  );
}
function AdminEntry() {
  const config = useEdition();
  const requireAdminMfa =
    useResource("account_settings")?.settings.require_admin_mfa ?? false;
  const loginPage = /^\/qcl\/login\/?$/.test(window.location.pathname);
  const [gate, setGate] = useState<"checking" | "allowed" | "denied" | "error">(
    "checking",
  );
  const [message, setMessage] = useState("");
  const [currentUser, setCurrentUser] = useState<AuthUser>();
  useEffect(() => {
    let active = true;
    (async () => {
      if (!config.enabled) {
        setGate("allowed");
        return;
      }
      if (loginPage) return;
      const user = await api.me();
      if (active) {
        setCurrentUser(user);
        setGate(
          (user.can_access_admin ?? user.is_admin) ? "allowed" : "denied",
        );
      }
    })().catch((e) => {
      if (e instanceof Error && "status" in e && e.status === 401) {
        window.location.replace(loginUrl("admin"));
        return;
      }
      if (active) {
        setGate("error");
        setMessage(e instanceof Error ? e.message : "无法验证登录状态");
      }
    });
    return () => {
      active = false;
    };
  }, [config, loginPage, requireAdminMfa]);
  if (!config.enabled && !/^\/admin(\/|$)/.test(window.location.pathname))
    return (
      <BrowserRouter>
        <main className="security-enrollment-page">
          <NotFound homeTo="/admin/overview" homeLabel="返回管理控制台" />
        </main>
      </BrowserRouter>
    );
  if (loginPage && config.enabled) return <AdminLogin />;
  if (gate !== "checking" && gate !== "allowed")
    return (
      <div className="admin-gate">
        <MessageToast
          message={
            gate === "denied"
              ? "你的账号没有管理后台权限，请联系管理员分配角色。"
              : message
          }
        />
        <a href="/account">个人中心</a>
        <a href="/qcl/login">重新登录后台</a>
      </div>
    );
  if (gate === "allowed" && currentUser?.mfa_enrollment_required)
    return (
      <main className="security-enrollment-page">
        <h1>启用管理员双重验证</h1>
        <p>先完成身份验证器设置并保存恢复码，即可进入管理后台。</p>
        <SecuritySettings enrollmentOnly />
        <Button
          variant="outline"
          onClick={() =>
            void api.logout().then(() => location.replace("/qcl/login"))
          }
        >
          退出登录
        </Button>
      </main>
    );
  return (
    // Keep the console mounted across authentication so open menus and focus survive.
    <PermissionsProvider
      user={currentUser}
      local={!config.enabled}
      trusted={config.capabilities?.trusted_permissions}
    >
      <AdminConsole
        key={accessKey(currentUser)}
        user={currentUser}
        pending={gate === "checking"}
      />
    </PermissionsProvider>
  );
}
function accessKey(user?: AuthUser) {
  return (
    user &&
    [
      user.id,
      user.role_id,
      user.is_admin,
      ...(user.permissions ?? []).slice().sort(),
    ].join(":")
  );
}

function AdminConsole({
  user,
  pending = false,
}: {
  user?: AuthUser;
  pending?: boolean;
}) {
  const { settings } = useSiteSettings();
  const publicEdition = useEdition().enabled;
  const errors = useErrors();
  const { can, local } = usePermissions();
  const home = firstPage(can, local);
  const { navigation, elements } = useAdminRoutes(labRoutes);
  const [menu, setMenu] = useState(false);
  const identity = accessKey(user);
  useLayoutEffect(() => {
    if (pending) return;
    admin.setScope("admin", identity);
    return () => admin.setScope("site");
  }, [pending, identity]);
  return (
    <BrowserRouter basename={publicEdition ? "/qcl" : "/admin"}>
      <div className="app-shell">
        <aside
          id="admin-sidebar"
          className={menu ? "sidebar expanded" : "sidebar"}
        >
          <NavLink to="/overview" className="brand">
            <span className="logo-mark">
              {settings.logo_url ? (
                <img
                  src={settings.logo_url}
                  alt=""
                  className="size-full object-contain"
                />
              ) : (
                <CircuitBoardIcon size={17} />
              )}
            </span>
            <span>
              <strong>{settings.short_name}</strong>
              <small>{settings.tagline}</small>
            </span>
          </NavLink>
          <nav aria-label="主导航">
            {groups.map(([group, label, Icon]) => {
              const items = navigation(group);
              if (!items.length) return null;
              return (
                <SidebarGroup
                  key={group}
                  label={label}
                  icon={<Icon />}
                  paths={items.map(([path]) => "/" + path)}
                >
                  {items.map(([path, title]) => (
                    <NavLink
                      end={path === "users"}
                      key={path}
                      to={"/" + path}
                      onClick={() => setMenu(false)}
                    >
                      <span className="admin-nav-dot" aria-hidden="true" />
                      <span>{title}</span>
                    </NavLink>
                  ))}
                </SidebarGroup>
              );
            })}
            {navigation("audit").map(([path, label]) => (
              <NavLink
                key={path}
                to={"/" + path}
                onClick={() => setMenu(false)}
              >
                <ScrollTextIcon />
                {label}
              </NavLink>
            ))}
          </nav>
          <nav className="admin-bottom-nav" aria-label="系统导航">
            {navigation("system").map(([path, label]) => (
              <NavLink
                key={path}
                to={"/" + path}
                onClick={() => setMenu(false)}
              >
                <SettingsIcon />
                {label}
              </NavLink>
            ))}
          </nav>
        </aside>
        <main>
          <AdminTopbar
            user={user}
            menuOpen={menu}
            onMenuToggle={() => setMenu((value) => !value)}
          />
          <div className="admin-notices" aria-live="polite">
            {Object.entries(errors).map(([topic, error]) => (
              <MessageToast key={topic} message={error} />
            ))}
          </div>
          <div className="admin-workspace" aria-busy={pending}>
            {pending ? (
              <PageLoading />
            ) : (
              <ResourceLoading home={home}>
                <Suspense fallback={<PageLoading />}>
                  <Routes>
                    <Route path="/" element={<Navigate replace to={home} />} />
                    <Route
                      path="/dashboard"
                      element={<Navigate replace to={home} />}
                    />
                    {elements}
                    <Route
                      path="/tftp"
                      element={<Navigate replace to="/settings?tab=tftp" />}
                    />
                    <Route
                      path="/server"
                      element={<Navigate replace to="/settings?tab=server" />}
                    />
                    <Route
                      path="*"
                      element={
                        <PagePanel
                          className="not-found-panel"
                          footer={
                            <span className="panel-status">
                              404 · 页面不存在
                            </span>
                          }
                        >
                          <NotFound homeTo={home} homeLabel="返回管理后台" />
                        </PagePanel>
                      }
                    />
                  </Routes>
                </Suspense>
              </ResourceLoading>
            )}
          </div>
        </main>
      </div>
    </BrowserRouter>
  );
}
function ResourceLoading({
  children,
  home,
}: {
  children: ReactNode;
  home: string;
}) {
  const { pathname } = useLocation();
  const { topic, denied } = usePageTopics(labRoutes);
  const { local } = usePermissions();
  const data = useResource(topic),
    errors = useErrors();
  if (denied && local && pathname !== home)
    return <Navigate replace to={home} />;
  if (denied)
    return (
      <Notice variant="destructive">当前角色没有此页面的访问权限。</Notice>
    );
  return (
    <ListDataLoadingContext.Provider
      value={data === undefined && !errors[topic]}
    >
      {children}
    </ListDataLoadingContext.Provider>
  );
}

function SidebarGroup({
  label,
  icon,
  paths,
  children,
}: {
  label: string;
  icon: ReactNode;
  paths: string[];
  children: ReactNode;
}) {
  const { pathname } = useLocation();
  const active = paths.some(
    (path) => pathname === path || pathname.startsWith(`${path}/`),
  );
  return (
    <details className="admin-nav-group" open>
      <summary className={active ? "active" : undefined}>
        {icon}
        <span>{label}</span>
        <span className="admin-nav-caret" aria-hidden="true">
          <ChevronRightIcon size={18} />
        </span>
      </summary>
      <div>{children}</div>
    </details>
  );
}

function PageLoading() {
  return (
    <PagePanel footer={<span className="panel-status">正在加载数据…</span>}>
      <div className="page-loading" role="status" aria-label="正在加载页面">
        <div className="startup-metrics">
          {[0, 1, 2].map((key) => (
            <Skeleton key={key} className="h-28 w-full" />
          ))}
        </div>
        <Skeleton className="h-80 w-full" />
      </div>
    </PagePanel>
  );
}
