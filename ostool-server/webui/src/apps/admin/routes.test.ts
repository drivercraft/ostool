import { describe, expect, it } from "vitest";
import { matchPath } from "react-router-dom";
import { firstPage, labRoutes } from "./lab-routes";
import { sharedRoutes, visible } from "./routes";

const granted = [
  "console.access",
  "dashboard.read",
  "sessions.manage",
  "devices.read",
];
const can = (permission: string) => granted.includes(permission);

describe("admin route access", () => {
  it("keeps identity and rental pages out of trusted Lab and Studio", () => {
    for (const path of [
      "/users",
      "/users/roles/new",
      "/users/roles/member",
      "/rentals/new",
      "/rental-requests",
    ]) {
      const matches = ({ path: pattern }: { path: string }) =>
        matchPath("/" + pattern, path);
      expect(sharedRoutes.find(matches)).toBeUndefined();
      const entry = labRoutes.find(matches)!;
      expect(visible(entry, { can: () => true, local: true })).toBe(false);
      expect(visible(entry, { can, local: false })).toBe(false);
    }
    const rentals = labRoutes.find((page) => page.path === "rentals")!;
    const admin = { can: () => true, local: false };
    expect(visible(rentals, admin, { rentals: false })).toBe(false);
    expect(visible(rentals, admin, { rentals: true })).toBe(true);
    expect(firstPage(can, true)).toBe("/overview");
    expect(firstPage((code) => code === "roles.read")).toBe("/users/roles");
  });

  it("requires both host capability and the edition's permission for jobs", () => {
    for (const path of ["/runtime-jobs", "/runtime-jobs/demo"]) {
      const entry = sharedRoutes.find((page) =>
        matchPath("/" + page.path, path),
      )!;
      expect(visible(entry, { can, local: true }, { jobs: false })).toBe(false);
      expect(visible(entry, { can, local: true }, { jobs: true })).toBe(true);
      expect(visible(entry, { can, local: false }, { jobs: true })).toBe(false);
      expect(entry.permission).toBe("system.admin");
    }
  });
});
