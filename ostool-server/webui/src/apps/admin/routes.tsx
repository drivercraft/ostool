import { lazy, useEffect } from "react";
import { matchPath, Route, useLocation } from "react-router-dom";
import { usePermissions } from "@/components/permissions";
import { admin, type Resources } from "@/api/events";
import type { Capabilities } from "@/api/client";
import { boardEditorId } from "./board-form";

const DocumentEditor = lazy(() =>
  import("./features/boards").then(({ DeviceDocuments }) => ({ default: DeviceDocuments })),
);
const BoardEditor = lazy(() =>
  import("./features/boards").then(({ BoardEditor }) => ({ default: BoardEditor })),
);
const Settings = lazy(() =>
  import("./features/settings").then(({ Settings }) => ({ default: Settings })),
);
const RuntimeSettings = lazy(() =>
  import("./features/settings").then(({ Server }) => ({ default: Server })),
);

type Capability = keyof Capabilities;
export type Entry = {
  path: string;
  label?: string;
  group?:
    | "dashboard"
    | "boards"
    | "sessions"
    | "rentals"
    | "users"
    | "audit"
    | "system";
  publicOnly?: boolean;
  permission: string;
  trustedPermission?: string;
  component: React.ComponentType;
  capability?: Capability;
  topic: keyof Resources;
  topics: (keyof Resources)[];
};
export const sharedRoutes: Entry[] = [
  {
    path: "boards",
    permission: "devices.read",
    label: "设备列表",
    group: "boards",
    component: lazy(() =>
      import("./features/boards").then(({ Boards }) => ({ default: Boards })),
    ),
    topic: "boards",
    topics: ["boards", "loaders", "virtual"],
  },
  ...["boards/new", "boards/:boardId"].map((path): Entry => ({
    path,
    component: BoardEditor,
    permission: "devices.manage",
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
    permission: "devices.read",
    label: "设备文档",
    group: "boards",
    component: DocumentEditor,
    capability: "device_documents",
    topic: "device_documents",
    topics: ["boards", "device_documents"],
  },
  {
    path: "device-documents/:boardId",
    permission: "devices.manage",
    component: DocumentEditor,
    capability: "device_documents",
    topic: "device_documents",
    topics: ["boards", "device_documents"],
  },
  {
    path: "dtbs",
    permission: "dtbs.read",
    label: "DTB 管理",
    group: "boards",
    component: lazy(() => import("./pages/Dtbs")),
    topic: "dtbs",
    topics: ["dtbs"],
  },
  {
    path: "sessions",
    permission: "sessions.read",
    label: "当前会话",
    group: "sessions",
    component: lazy(() => import("./pages/Sessions")),
    topic: "sessions",
    topics: ["sessions", "boards"],
  },
  {
    path: "runtime-jobs/:jobId?",
    permission: "system.admin",
    trustedPermission: "sessions.manage",
    label: "会话任务",
    group: "sessions",
    component: lazy(() => import("./pages/Jobs")),
    capability: "jobs",
    topic: "jobs",
    topics: ["jobs"],
  },
  {
    path: "session-history",
    permission: "sessions.read",
    label: "会话历史",
    group: "sessions",
    component: lazy(() => import("./pages/LeaseHistory")),
    capability: "session_history",
    topic: "session_history",
    topics: ["session_history"],
  },
  {
    path: "settings",
    permission: "console.access",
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

const required: Partial<Record<keyof Resources, string>> = {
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

export function visible(
  { path, capability, publicOnly, permission, trustedPermission }: Entry,
  { can, local }: ReturnType<typeof usePermissions>,
  caps = admin.capabilities,
) {
  if (publicOnly && local) return false;
  if (capability && !caps[capability]) return false;
  if (!can(local && trustedPermission ? trustedPermission : permission))
    return false;
  return (
    path !== "settings" ||
    can("runtime.read") ||
    can("server.read") ||
    (caps.site && (can("site.read") || (!local && can("security.read"))))
  );
}

export function useAdminRoutes(routes = sharedRoutes) {
  const permissions = usePermissions();
  const entries = routes.filter((entry) => visible(entry, permissions));
  return {
    elements: entries.map(({ path, component: Page }) => (
      <Route key={path} path={"/" + path} element={<Page />} />
    )),
    navigation: (group?: Entry["group"]) =>
      entries.flatMap(({ path, label, group: section }) =>
        label && (!group || section === group)
          ? [[path.split("/:")[0], label] as const]
          : [],
      ),
  };
}

export function usePageTopics(routes = sharedRoutes) {
  const { pathname, search } = useLocation();
  const permissions = usePermissions();
  const { can, local, user } = permissions;
  const entry = routes.find(({ path }) => matchPath("/" + path, pathname));
  const allowed = entry && visible(entry, permissions);
  const topic =
    entry?.topic === "server" && !can("server.read") && !can("runtime.read")
      ? "site"
      : (entry?.topic ?? "site");
  useEffect(() => {
    const caps = admin.capabilities;
    const common = [
      ...(caps.site ? ["site"] : []),
      ...(!local && can("security.read") ? ["account_settings"] : []),
      ...(can("devices.read") ? ["runtimes"] : []),
      ...(can("devices.power") ? ["power_actions"] : []),
    ];
    const topics = entry?.topics ?? [];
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
  }, [pathname, search, local, user, entry, allowed]);
  return { topic, denied: !!entry && !allowed };
}
