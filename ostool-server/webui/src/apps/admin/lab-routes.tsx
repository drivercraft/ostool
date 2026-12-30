import { lazy } from "react";
import { PagePanel } from "@/components/page-panel";
import { SecuritySettings } from "@/components/security-settings";
import { sharedRoutes, visible, type Entry } from "./routes";

const Overview = lazy(() => import("./features/overview/Overview"));
const Audits = lazy(() => import("@/apps/admin/pages/Audits"));
const Rentals = lazy(() => import("@/apps/admin/pages/Rentals"));
const RentalEditor = lazy(() => import("@/apps/admin/pages/RentalEditor"));
const Users = lazy(() => import("@/apps/admin/pages/Users"));
const Roles = lazy(() => import("@/apps/admin/pages/Roles"));
const RoleEditor = lazy(() => import("@/apps/admin/pages/RoleEditor"));
const RentalRequests = lazy(() => import("@/apps/admin/pages/RentalRequests"));

const roleTopics: Entry["topics"] = [
  "roles",
  "listing",
  "deployment",
  "permissions",
];
const rentalTopics: Entry["topics"] = ["boards", "listing", "rental_editor"];

export const labRoutes: Entry[] = [
  {
    path: "overview",
    permission: "dashboard.read",
    label: "运行状态",
    group: "dashboard",
    component: Overview,
    topic: "dashboard",
    topics: ["dashboard"],
  },
  {
    path: "jobs",
    permission: "dashboard.read",
    label: "后台任务",
    group: "dashboard",
    component: () => <Overview view="jobs" />,
    topic: "dashboard",
    topics: ["dashboard"],
  },
  {
    path: "operations",
    permission: "dashboard.read",
    label: "运营状态",
    group: "dashboard",
    component: () => <Overview view="operations" />,
    topic: "dashboard",
    topics: ["dashboard"],
  },
  ...sharedRoutes,
  {
    path: "rentals",
    capability: "rentals",
    permission: "rentals.read",
    label: "租赁列表",
    group: "rentals",
    publicOnly: true,
    component: Rentals,
    topic: "listing",
    topics: rentalTopics,
  },
  ...["rentals/new", "rentals/:rentalId"].map((path): Entry => ({
    path,
    publicOnly: true,
    component: RentalEditor,
    capability: "rentals",
    permission: "rentals.manage",
    topic: "rental_editor",
    topics: rentalTopics,
  })),
  {
    path: "rental-requests",
    capability: "rentals",
    permission: "requests.read",
    label: "租赁申请",
    group: "rentals",
    publicOnly: true,
    component: RentalRequests,
    topic: "listing",
    topics: ["listing"],
  },
  {
    path: "users",
    permission: "users.read",
    label: "用户列表",
    group: "users",
    publicOnly: true,
    component: Users,
    topic: "listing",
    topics: ["roles", "listing", "deployment"],
  },
  {
    path: "users/roles",
    permission: "roles.read",
    label: "用户角色",
    group: "users",
    publicOnly: true,
    component: Roles,
    topic: "roles",
    topics: roleTopics,
  },
  ...["users/roles/new", "users/roles/:roleId"].map((path): Entry => ({
    path,
    publicOnly: true,
    component: RoleEditor,
    permission: "roles.read",
    topic: "roles",
    topics: roleTopics,
  })),
  {
    path: "audits",
    permission: "audits.read",
    label: "审计日志",
    group: "audit",
    component: Audits,
    topic: "audit",
    topics: ["audit"],
  },
  {
    path: "account",
    permission: "dashboard.read",
    publicOnly: true,
    component: () => (
      <PagePanel>
        <SecuritySettings />
      </PagePanel>
    ),
    topic: "site",
    topics: [],
  },
];

export function firstPage(can: (code: string) => boolean, local = false) {
  const entry = labRoutes.find(
    (page) =>
      page.label && page.group !== "system" && visible(page, { can, local }),
  );
  return entry ? "/" + entry.path.split("/:")[0] : "/settings";
}
