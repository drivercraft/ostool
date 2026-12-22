import { MessageToast } from "@/components/message-toast";
import {
  PermissionsProvider,
  usePermissions,
  pagePermission,
  firstPage,
} from "@/components/permissions";
import {
  SiteSettingsProvider,
  useSiteSettings,
} from "@/components/site-settings";
import { loginUrl } from "@/auth-session";
import { NotFound } from "@/components/not-found";
import { SecuritySettings } from "@/components/security-settings";
import { PagePanel } from "@/components/page-panel";
import AdminLogin from "@/apps/admin/pages/AdminLogin";
import { lazy, Suspense, useEffect, useState, type ReactNode } from "react";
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
import { api, type AuthUser } from "@/api/client";
import { ThemeProvider } from "next-themes";
import { AdminTopbar } from "@/apps/admin/components/admin-topbar";
import { admin, useErrors, useResource } from "@/api/events";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { Toaster } from "@/components/ui/sonner";
import { Notice, ListDataLoadingContext } from "@/components/forms";
const DeviceDocuments = lazy(
  () => import("@/apps/admin/pages/DeviceDocuments"),
);
const Boards = lazy(() => import("@/apps/admin/pages/Boards"));
const BoardEditor = lazy(() => import("@/apps/admin/pages/BoardEditor"));
const Overview = lazy(() => import("@/apps/admin/pages/Overview"));
const Audits = lazy(() => import("@/apps/admin/pages/Audits"));
const Dtbs = lazy(() => import("@/apps/admin/pages/Dtbs"));
const Jobs = lazy(() => import("@/apps/admin/pages/Jobs"));
const Sessions = lazy(() => import("@/apps/admin/pages/Sessions"));
const LeaseHistory = lazy(() => import("@/apps/admin/pages/LeaseHistory"));
const Settings = lazy(() => import("@/apps/admin/pages/SystemSettings"));
const Rentals = lazy(() => import("@/apps/admin/pages/Rentals"));
const RentalEditor = lazy(() => import("@/apps/admin/pages/RentalEditor"));
const Users = lazy(() => import("@/apps/admin/pages/Users"));
const Roles = lazy(() => import("@/apps/admin/pages/Roles"));
const RoleEditor = lazy(() => import("@/apps/admin/pages/RoleEditor"));
const RentalRequests = lazy(() => import("@/apps/admin/pages/RentalRequests"));
const boardNavigation = [
  ["boards", "设备列表"],
  ["device-documents", "设备文档"],
  ["dtbs", "DTB 管理"],
] as const;
const sessionNavigation = [
  ["sessions", "当前会话"],
  ["runtime-jobs", "会话任务"],
  ["session-history", "会话历史"],
] as const;
const userNavigation = [
  ["users", "用户列表"],
  ["users/roles", "用户角色"],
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
    <PermissionsProvider user={currentUser} local={!config.enabled}>
      <AdminConsole user={currentUser} pending={gate === "checking"} />
    </PermissionsProvider>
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
  const { can } = usePermissions();
  const visibleBoardNavigation = boardNavigation.filter(
    ([path]) =>
      (publicEdition || path !== "device-documents") &&
      can(pagePermission("/" + path, false, !publicEdition)),
  );
  const [menu, setMenu] = useState(false);
  useEffect(() => {
    if (pending) return;
    admin.setScope("admin", user?.id);
    return () => admin.setScope("site");
  }, [pending, user?.id]);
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
            {can("dashboard.read") && (
              <SidebarGroup
                label="仪表盘"
                icon={<LayoutDashboardIcon />}
                paths={["/overview", "/jobs", "/operations"]}
              >
                {[
                  ["/overview", "运行状态"],
                  ["/jobs", "后台任务"],
                  ["/operations", "运营状态"],
                ]
                  .filter(([path]) => can(pagePermission(path)))
                  .map(([path, label]) => (
                    <NavLink
                      key={path}
                      to={path}
                      onClick={() => setMenu(false)}
                    >
                      <span className="admin-nav-dot" aria-hidden="true" />
                      <span>{label}</span>
                    </NavLink>
                  ))}
              </SidebarGroup>
            )}
            {visibleBoardNavigation.length > 0 && (
              <SidebarGroup
                label="设备管理"
                icon={<CircuitBoardIcon />}
                paths={visibleBoardNavigation.map(([path]) => "/" + path)}
              >
                {visibleBoardNavigation.map(([path, label]) => (
                  <NavLink
                    key={path}
                    to={`/${path}`}
                    onClick={() => setMenu(false)}
                  >
                    <span className="admin-nav-dot" aria-hidden="true" />
                    <span>{label}</span>
                  </NavLink>
                ))}
              </SidebarGroup>
            )}
            {sessionNavigation.some(([path]) =>
              can(pagePermission("/" + path, false, !publicEdition)),
            ) && (
              <SidebarGroup
                label="会话管理"
                icon={<MonitorIcon />}
                paths={sessionNavigation.map(([path]) => "/" + path)}
              >
                {sessionNavigation
                  .filter(([path]) =>
                    can(pagePermission("/" + path, false, !publicEdition)),
                  )
                  .map(([path, label]) => (
                    <NavLink
                      key={path}
                      to={`/${path}`}
                      onClick={() => setMenu(false)}
                    >
                      <span className="admin-nav-dot" aria-hidden="true" />
                      <span>{label}</span>
                    </NavLink>
                  ))}
              </SidebarGroup>
            )}
            {publicEdition && (
              <>
                {(can("rentals.read") || can("requests.read")) && (
                  <SidebarGroup
                    label="租赁管理"
                    icon={<CalendarClockIcon />}
                    paths={["/rentals", "/rental-requests"]}
                  >
                    {can("rentals.read") && (
                      <NavLink to="/rentals" onClick={() => setMenu(false)}>
                        <span className="admin-nav-dot" aria-hidden="true" />
                        <span>租赁列表</span>
                      </NavLink>
                    )}
                    {can("requests.read") && (
                      <NavLink
                        to="/rental-requests"
                        onClick={() => setMenu(false)}
                      >
                        <span className="admin-nav-dot" aria-hidden="true" />
                        <span>租赁申请</span>
                      </NavLink>
                    )}
                  </SidebarGroup>
                )}
                {userNavigation.some(([path]) =>
                  can(pagePermission("/" + path, false, !publicEdition)),
                ) && (
                  <SidebarGroup
                    label="用户管理"
                    icon={<UserCircleIcon />}
                    paths={["/users"]}
                  >
                    {userNavigation
                      .filter(([path]) =>
                        can(pagePermission("/" + path, false, !publicEdition)),
                      )
                      .map(([path, label]) => (
                        <NavLink
                          end={path === "users"}
                          key={path}
                          to={`/${path}`}
                          onClick={() => setMenu(false)}
                        >
                          <span className="admin-nav-dot" aria-hidden="true" />
                          <span>{label}</span>
                        </NavLink>
                      ))}
                  </SidebarGroup>
                )}
              </>
            )}
            {can("audits.read") && (
              <NavLink to="/audits" onClick={() => setMenu(false)}>
                <ScrollTextIcon />
                审计日志
              </NavLink>
            )}
          </nav>
          <nav className="admin-bottom-nav" aria-label="系统导航">
            {["site.read", "server.read", "security.read"].some(can) && (
              <NavLink to="/settings" onClick={() => setMenu(false)}>
                <SettingsIcon />
                系统设置
              </NavLink>
            )}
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
              <ResourceLoading>
                <Suspense fallback={<PageLoading />}>
                  <Routes>
                    <Route
                      path="/"
                      element={<Navigate replace to={firstPage(can)} />}
                    />
                    <Route path="/overview" element={<Overview />} />
                    <Route path="/jobs" element={<Overview view="jobs" />} />
                    <Route
                      path="/operations"
                      element={<Overview view="operations" />}
                    />
                    <Route path="/audits" element={<Audits />} />
                    <Route
                      path="/dashboard"
                      element={<Navigate replace to={firstPage(can)} />}
                    />
                    <Route path="/boards" element={<Boards />} />
                    <Route path="/boards/new" element={<BoardEditor />} />
                    <Route path="/boards/:boardId" element={<BoardEditor />} />
                    <Route
                      path="/device-documents"
                      element={<DeviceDocuments />}
                    />
                    <Route
                      path="/device-documents/:boardId"
                      element={<DeviceDocuments />}
                    />
                    <Route path="/dtbs" element={<Dtbs />} />
                    <Route path="/sessions" element={<Sessions />} />
                    <Route path="/runtime-jobs/:jobId?" element={<Jobs />} />
                    <Route path="/session-history" element={<LeaseHistory />} />
                    <Route
                      path="/tftp"
                      element={<Navigate replace to="/settings?tab=tftp" />}
                    />
                    <Route
                      path="/server"
                      element={<Navigate replace to="/settings?tab=server" />}
                    />
                    <Route path="/settings" element={<Settings />} />
                    <Route
                      path="/users"
                      element={
                        publicEdition ? (
                          <Users />
                        ) : (
                          <Navigate replace to={firstPage(can)} />
                        )
                      }
                    />
                    <Route
                      path="/users/roles"
                      element={
                        publicEdition ? (
                          <Roles />
                        ) : (
                          <Navigate replace to={firstPage(can)} />
                        )
                      }
                    />
                    <Route path="/users/roles/new" element={<RoleEditor />} />
                    <Route
                      path="/users/roles/:roleId"
                      element={<RoleEditor />}
                    />

                    <Route
                      path="/account"
                      element={
                        publicEdition ? (
                          <PagePanel>
                            <SecuritySettings />
                          </PagePanel>
                        ) : (
                          <Navigate replace to={firstPage(can)} />
                        )
                      }
                    />
                    <Route
                      path="/rental-requests"
                      element={
                        publicEdition ? (
                          <RentalRequests />
                        ) : (
                          <Navigate replace to={firstPage(can)} />
                        )
                      }
                    />
                    <Route
                      path="/rentals/new"
                      element={
                        publicEdition ? (
                          <RentalEditor />
                        ) : (
                          <Navigate replace to={firstPage(can)} />
                        )
                      }
                    />
                    <Route
                      path="/rentals/:rentalId"
                      element={
                        publicEdition ? (
                          <RentalEditor />
                        ) : (
                          <Navigate replace to={firstPage(can)} />
                        )
                      }
                    />
                    <Route
                      path="/rentals"
                      element={
                        publicEdition ? (
                          <Rentals />
                        ) : (
                          <Navigate replace to={firstPage(can)} />
                        )
                      }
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
                          <NotFound
                            homeTo={firstPage(can)}
                            homeLabel="返回管理后台"
                          />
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
function ResourceLoading({ children }: { children: ReactNode }) {
  const { pathname, search } = useLocation();
  const topic =
    pathname === "/runtime-jobs" || pathname.startsWith("/runtime-jobs/")
      ? "jobs"
      : pathname.startsWith("/users/roles")
        ? "roles"
        : pathname.startsWith("/boards")
          ? "boards"
          : pathname.startsWith("/device-documents")
            ? "device_documents"
            : pathname.startsWith("/dtbs")
              ? "dtbs"
              : pathname.startsWith("/session-history")
                ? "session_history"
                : pathname.startsWith("/sessions")
                  ? "sessions"
                  : "site";
  const { can, local, user } = usePermissions();
  const data = useResource(topic),
    errors = useErrors();
  useEffect(() => {
    const common = [
      "site",
      ...(!local && can("security.read") ? ["account_settings"] : []),
      ...(can("devices.read") ? ["runtimes"] : []),
      ...(can("devices.power") ? ["power_actions"] : []),
    ];
    const topics =
      topic === "jobs"
        ? ["jobs"]
        : ["/overview", "/jobs", "/operations"].some((path) =>
              pathname.startsWith(path),
            )
          ? ["dashboard"]
          : pathname.startsWith("/boards/")
            ? [
                "boards",
                "serial",
                "dtbs",
                "loaders",
                "virtual",
                "tftp_status",
                "sessions",
                "serial_manager",
                "ota",
              ]
            : pathname.startsWith("/device-documents")
              ? ["boards", "device_documents"]
              : pathname === "/boards"
                ? ["boards", "loaders", "virtual"]
                : pathname.startsWith("/dtbs")
                  ? ["dtbs"]
                  : pathname.startsWith("/session-history")
                    ? ["session_history"]
                    : pathname.startsWith("/sessions")
                      ? ["sessions", ...(can("devices.read") ? ["boards"] : [])]
                      : pathname.startsWith("/users")
                        ? ["roles", "listing", "deployment"]
                        : pathname.startsWith("/rentals")
                          ? ["boards", "listing", "rental_editor"]
                          : pathname.startsWith("/rental-requests")
                            ? ["listing"]
                            : pathname.startsWith("/audits")
                              ? ["audit"]
                              : pathname.startsWith("/settings")
                                ? [
                                    ...(!local
                                      ? ["legal_history", "mail_deliveries"]
                                      : []),
                                    "server",
                                    "network",
                                    "tftp",
                                    "tftp_status",
                                  ]
                                : [];
    const copyId =
      pathname === "/boards/new"
        ? new URLSearchParams(search).get("copy")
        : null;
    const editing =
      pathname.startsWith("/boards/") && pathname !== "/boards/new";
    admin.setBoardEditor(
      editing ? decodeURIComponent(pathname.slice("/boards/".length)) : copyId,
    );
    const required: Record<string, string> = {
      boards: "devices.read",
      serial: "devices.read",
      loaders: "devices.read",
      virtual: "devices.read",
      serial_manager: "devices.read",
      network: "devices.read",
      dtbs: "dtbs.read",
      ota: "ota.read",
      tftp: "server.read",
      tftp_status: "server.read",
      server: "server.read",
      sessions: "sessions.read",
      roles: "roles.read",
      legal_history: "site.read",
      mail_deliveries: "security.read",
      rental_editor: "rentals.manage",
    };
    admin.setTopics([
      ...common,
      ...(can(pagePermission(pathname, false, local))
        ? topics.filter((key) => !required[key] || can(required[key]))
        : []),
      ...(!local && pathname.startsWith("/users/roles") ? ["permissions"] : []),
      ...((editing || copyId) && can("devices.manage") ? ["board_editor"] : []),
    ]);
  }, [pathname, search, local, user, topic]);
  if (local && !can(pagePermission(pathname, false, local)))
    return <Navigate replace to={firstPage(can)} />;
  if (!can(pagePermission(pathname, false, local)))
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
