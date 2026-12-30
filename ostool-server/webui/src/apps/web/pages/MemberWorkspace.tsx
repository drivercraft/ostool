import { MessageToast } from "@/components/message-toast";
import { NotFound } from "@/components/not-found";
import {
  Link,
  NavLink,
  Navigate,
  Route,
  Routes,
  useLocation,
} from "react-router-dom";
import {
  CalendarClock,
  ClipboardList,
  KeyRound,
  LayoutDashboard,
  ShieldCheck,
  UserRound,
} from "lucide-react";
import { type AuthUser } from "@/types/api.generated";
import { useAccountConnection, useAccountErrors } from "@/api/events";
import { useSiteSession } from "@/apps/web/session";
import { Skeleton } from "@/components/ui/skeleton";
import { Overview } from "./member/Overview";
import { Profile } from "./member/Profile";
import { Security, Password } from "./member/Security";
import { MyRentals, MyRequests } from "./member/Rentals";
import { Tokens } from "./member/Tokens";

const navigation = [
  {
    title: "工作空间",
    items: [
      ["/account", "工作台总览", LayoutDashboard],
      ["/account/rentals", "我的租赁", CalendarClock],
      ["/account/requests", "租赁申请", ClipboardList],
    ],
  },
  {
    title: "账号设置",
    items: [
      ["/account/profile", "基本信息", UserRound],
      ["/account/security", "账号安全", ShieldCheck],
      ["/account/password", "修改密码", KeyRound],
      ["/account/tokens", "访问令牌", KeyRound],
    ],
  },
] as const;

export default function MemberWorkspace() {
  const { user, checking, error } = useSiteSession();
  const connection = useAccountConnection(),
    errors = useAccountErrors();
  const location = useLocation();
  if (checking)
    return (
      <main className="member-workspace" aria-busy="true">
        <MemberSidebar />
        <div className="member-main">
          <Skeleton className="h-20 w-full" />
          <div className="startup-metrics">
            {[0, 1, 2].map((key) => (
              <Skeleton key={key} className="h-28 w-full" />
            ))}
          </div>
          <Skeleton className="h-72 w-full" />
        </div>
      </main>
    );
  if (!user)
    return error ? (
      <main className="member-loading">
        <MessageToast message={error} />
        <Link to="/login">重新登录</Link>
      </main>
    ) : (
      <Navigate
        replace
        to={`/login?redirect=${encodeURIComponent(location.pathname + location.search)}`}
      />
    );
  return (
    <main className="member-workspace">
      <MemberSidebar user={user} />
      <div className="member-main">
        {connection === "reconnecting" && (
          <MessageToast
            kind="warning"
            message="连接暂时中断，输入已保留，恢复后自动同步。"
          />
        )}
        {Object.entries(errors).map(([key, message]) => (
          <MessageToast key={key} message={message} />
        ))}
        <Routes>
          <Route index element={<Overview user={user} />} />
          <Route path="profile" element={<Profile user={user} />} />
          <Route path="security" element={<Security />} />
          <Route path="password" element={<Password />} />
          <Route path="rentals" element={<MyRentals />} />
          <Route path="requests" element={<MyRequests />} />
          <Route path="tokens" element={<Tokens />} />
          <Route
            path="*"
            element={<NotFound homeTo="/account" homeLabel="返回个人工作台" />}
          />
        </Routes>
      </div>
    </main>
  );
}
function MemberSidebar({ user }: { user?: AuthUser }) {
  return (
    <aside className="member-sidebar">
      <div className="member-identity">
        {user ? (
          <span className="site-avatar">
            {(user.display_name || user.username).slice(0, 1).toUpperCase()}
          </span>
        ) : (
          <Skeleton className="size-9" />
        )}
        <div>
          <strong>
            {user?.display_name || user?.username || "个人工作台"}
          </strong>
          <small>{user ? user.email : "正在验证登录状态…"}</small>
        </div>
      </div>
      <nav aria-label="个人中心导航">
        {navigation.map((group) => (
          <div className="member-nav-group" key={group.title}>
            <span>{group.title}</span>
            {group.items.map(([path, label, Icon]) => (
              <NavLink key={path} to={path} end={path === "/account"}>
                <Icon size={18} />
                {label}
              </NavLink>
            ))}
          </div>
        ))}
      </nav>
    </aside>
  );
}
