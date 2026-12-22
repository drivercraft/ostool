import { useEffect } from "react";
import {
  BrowserRouter,
  NavLink,
  Navigate,
  Route,
  Routes,
} from "react-router-dom";
import { admin, useConnection } from "@/api/events";
import { PermissionsProvider } from "@/components/permissions";
import { Toaster } from "@/components/ui/sonner";
import Boards from "./pages/Boards";
import BoardEditor from "./pages/BoardEditor";
import Dtbs from "./pages/Dtbs";
import Sessions from "./pages/Sessions";
import Jobs from "./pages/Jobs";

export default function Studio() {
  const connection = useConnection();
  useEffect(() => {
    admin.connect();
    return admin.disconnect;
  }, []);
  return (
    <PermissionsProvider local>
      <BrowserRouter basename="/admin">
        <main className="mx-auto flex min-h-screen max-w-screen-2xl flex-col gap-4 p-5">
          <header className="flex flex-wrap items-center gap-5 border-b pb-4">
            <strong>ostool Studio</strong>
            {[
              ["jobs", "会话任务"],
              ["boards", "开发板"],
              ["dtbs", "DTB 管理"],
              ["sessions", "当前会话"],
            ].map(([path, label]) => (
              <NavLink
                className={({ isActive }) =>
                  isActive
                    ? "font-semibold text-primary underline"
                    : "text-muted-foreground"
                }
                key={path}
                to={"/" + path}
              >
                {label}
              </NavLink>
            ))}
            <span role="status" className="ml-auto text-sm">
              {connection === "connected"
                ? "已连接"
                : connection === "connecting"
                  ? "正在连接…"
                  : "连接中断，正在重试。凭证过期时请重新打开 Studio。"}
            </span>
          </header>
          <Routes>
            <Route path="/jobs/:jobId?" element={<Jobs />} />
            <Route path="/boards" element={<Boards />} />
            <Route path="/boards/new" element={<BoardEditor />} />
            <Route path="/boards/:boardId" element={<BoardEditor />} />
            <Route path="/dtbs" element={<Dtbs />} />
            <Route path="/sessions" element={<Sessions />} />
            <Route path="*" element={<Navigate replace to="/jobs" />} />
          </Routes>
        </main>
        <Toaster />
      </BrowserRouter>
    </PermissionsProvider>
  );
}
