import { useAdminRoutes, usePageTopics } from "./routes";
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
export default function Studio() {
  return (
    <PermissionsProvider local trusted={admin.capabilities.trusted_permissions}>
      <BrowserRouter basename="/admin">
        <StudioConsole />
      </BrowserRouter>
    </PermissionsProvider>
  );
}
function StudioConsole() {
  const { navigation, elements } = useAdminRoutes();
  usePageTopics();
  const connection = useConnection();
  useEffect(() => {
    admin.setScope("admin");
    admin.connect();
    return admin.disconnect;
  }, []);
  return (
    <>
      <main className="mx-auto flex min-h-screen max-w-screen-2xl flex-col gap-4 p-5">
        <header className="flex flex-wrap items-center gap-5 border-b pb-4">
          <strong>ostool Studio</strong>
          {navigation().map(([path, label]) => (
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
                : connection === "expired"
                  ? "凭证已失效，请重新打开 Studio。"
                  : "连接中断，正在重试。"}
          </span>
        </header>
        <Routes>
          {elements}
          <Route path="*" element={<Navigate replace to="/runtime-jobs" />} />
        </Routes>
      </main>
      <Toaster />
    </>
  );
}
