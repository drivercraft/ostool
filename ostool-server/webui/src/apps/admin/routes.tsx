import { lazy, useEffect } from "react";
import { matchPath, Route, useLocation } from "react-router-dom";
import { pagePermission, usePermissions } from "@/components/permissions";
import { admin } from "@/api/events";
import type { Capabilities } from "@/api/client";
import { boardEditorId } from "./board-form";

const DocumentEditor = lazy(() => import("./pages/DeviceDocuments"));
const BoardEditor = lazy(() => import("./pages/BoardEditor"));
const Settings = lazy(() => import("./pages/SystemSettings"));
const RuntimeSettings = lazy(() =>
  import("./pages/Settings").then(({ Server }) => ({ default: Server })),
);

type Capability = keyof Capabilities;
type Entry = {
  path: string;
  label?: string;
  group?: "boards" | "sessions" | "system";
  component: React.ComponentType;
  capability?: Capability;
  topic:
    | "boards"
    | "device_documents"
    | "dtbs"
    | "jobs"
    | "sessions"
    | "session_history"
    | "server";
  topics: string[];
};
const routes: Entry[] = [
  {
    path: "boards",
    label: "设备列表",
    group: "boards",
    component: lazy(() => import("./pages/Boards")),
    topic: "boards",
    topics: ["boards", "loaders", "virtual"],
  },
  ...["boards/new", "boards/:boardId"].map((path): Entry => ({
    path,
    component: BoardEditor,
    topic: "boards",
    topics: [
      "boards",
      "serial",
      "dtbs",
      "loaders",
      "virtual",
      "tftp_status",
      "sessions",
      "serial_manager",
      "ota",
    ],
  })),
  {
    path: "device-documents",
    label: "设备文档",
    group: "boards",
    component: DocumentEditor,
    capability: "device_documents",
    topic: "device_documents",
    topics: ["boards", "device_documents"],
  },
  {
    path: "device-documents/:boardId",
    component: DocumentEditor,
    capability: "device_documents",
    topic: "device_documents",
    topics: ["boards", "device_documents"],
  },
  {
    path: "dtbs",
    label: "DTB 管理",
    group: "boards",
    component: lazy(() => import("./pages/Dtbs")),
    topic: "dtbs",
    topics: ["dtbs"],
  },
  {
    path: "sessions",
    label: "当前会话",
    group: "sessions",
    component: lazy(() => import("./pages/Sessions")),
    topic: "sessions",
    topics: ["sessions", "boards"],
  },
  {
    path: "runtime-jobs/:jobId?",
    label: "会话任务",
    group: "sessions",
    component: lazy(() => import("./pages/Jobs")),
    capability: "jobs",
    topic: "jobs",
    topics: ["jobs"],
  },
  {
    path: "session-history",
    label: "会话历史",
    group: "sessions",
    component: lazy(() => import("./pages/LeaseHistory")),
    capability: "session_history",
    topic: "session_history",
    topics: ["session_history"],
  },
  {
    path: "settings",
    group: "system",
    label: "系统设置",
    component: () =>
      admin.capabilities.site ? <Settings /> : <RuntimeSettings />,
    capability: "runtime_settings",
    topic: "server",
    topics: [
      "legal_history",
      "mail_deliveries",
      "server",
      "network",
      "tftp",
      "tftp_status",
    ],
  },
];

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
  sessions: "sessions.read",
  session_history: "sessions.read",
  roles: "roles.read",
  legal_history: "site.read",
  mail_deliveries: "security.read",
  rental_editor: "rentals.manage",
};

function visible(
  { path, capability }: Entry,
  { can, local }: ReturnType<typeof usePermissions>,
) {
  if (capability && !admin.capabilities[capability]) return false;
  if (!can(pagePermission("/" + path, false, local))) return false;
  return (
    path !== "settings" ||
    can("runtime.read") ||
    can("server.read") ||
    (admin.capabilities.site &&
      (can("site.read") || (!local && can("security.read"))))
  );
}

export function useAdminRoutes() {
  const permissions = usePermissions();
  const entries = routes.filter((entry) => visible(entry, permissions));
  return {
    elements: entries.map(({ path, component: Page }) => (
      <Route key={path} path={"/" + path} element={<Page />} />
    )),
    navigation: (group?: Entry["group"]) =>
      entries.flatMap(({ path, label, group: section }) =>
        label && (!group || section === group)
          ? [[path.split("/")[0], label] as const]
          : [],
      ),
  };
}

export function usePageTopics() {
  const { pathname, search } = useLocation();
  const permissions = usePermissions();
  const { can, local, user } = permissions;
  const entry = routes.find(({ path }) => matchPath("/" + path, pathname));
  const roles = pathname.startsWith("/users/roles");
  const topic =
    entry?.topic === "server" && !can("server.read") && !can("runtime.read")
      ? "site"
      : (entry?.topic ?? (roles ? "roles" : "site"));
  useEffect(() => {
    const caps = admin.capabilities;
    const common = [
      ...(caps.site ? ["site"] : []),
      ...(!local && can("security.read") ? ["account_settings"] : []),
      ...(can("devices.read") ? ["runtimes"] : []),
      ...(can("devices.power") ? ["power_actions"] : []),
    ];
    const topics =
      entry?.topics ??
      (["/overview", "/jobs", "/operations"].some((path) =>
        pathname.startsWith(path),
      )
        ? ["dashboard"]
        : pathname.startsWith("/users")
          ? [
              "roles",
              "listing",
              "deployment",
              ...(!local && roles ? ["permissions"] : []),
            ]
          : pathname.startsWith("/rentals")
            ? ["boards", "listing", "rental_editor"]
            : pathname.startsWith("/rental-requests")
              ? ["listing"]
              : pathname.startsWith("/audits")
                ? ["audit"]
                : []);
    const allowed = entry
      ? visible(entry, permissions)
      : caps.site && can(pagePermission(pathname, false, local));
    admin.setTopics(
      [
        ...common,
        ...(allowed
          ? topics.filter((key) => {
              if (!caps.site && ["loaders", "virtual", "ota"].includes(key))
                return false;
              if (key === "server" || key === "tftp_status")
                return can("runtime.read") || can("server.read");
              if (key === "tftp" && !caps.tftp_management) return false;
              if (local && ["legal_history", "mail_deliveries"].includes(key))
                return false;
              return !required[key] || can(required[key]);
            })
          : []),
      ],
      allowed && can("devices.manage") ? boardEditorId(pathname, search) : null,
    );
  }, [pathname, search, local, user, entry, roles]);
  return topic;
}
