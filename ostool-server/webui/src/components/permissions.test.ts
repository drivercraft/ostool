import { describe, expect, it } from "vitest";
import type { AuthUser } from "@/api/client";
import { firstPage, hasPermission, pagePermission } from "./permissions";

const administrator: AuthUser = {
  id: "admin",
  username: "admin",
  email: "admin@example.test",
  display_name: null,
  is_admin: true,
};

describe("edition capabilities", () => {
  const grants = [
    "console.access",
    "dashboard.read",
    "sessions.manage",
    "devices.read",
  ];
  it("uses only the grants advertised by the trusted host", () => {
    expect(hasPermission(undefined, grants, "devices.read")).toBe(true);
    expect(hasPermission(undefined, grants, "devices.manage")).toBe(false);
    expect(hasPermission(administrator, [], "devices.read")).toBe(false);
  });
  it("disables identity, registration security and rental capabilities even for a stored administrator", () => {
    for (const code of [
      "users.read",
      "users.manage",
      "roles.manage",
      "rentals.read",
      "rentals.manage",
      "requests.manage",
      "security.read",
      "security.manage",
      "system.admin",
    ])
      expect(hasPermission(administrator, grants, code), code).toBe(false);
    for (const path of [
      "/users",
      "/users/roles/new",
      "/users/roles/member",
      "/rentals/new",
      "/rental-requests",
    ])
      expect(hasPermission(undefined, grants, pagePermission(path)), path).toBe(
        false,
      );
    expect(firstPage((code) => hasPermission(undefined, grants, code))).toBe(
      "/overview",
    );
  });
  it("limits the shared job feed to system administrators in the public edition", () => {
    for (const path of ["/runtime-jobs", "/runtime-jobs/demo"]) {
      expect(pagePermission(path)).toBe("system.admin");
      expect(
        hasPermission(undefined, grants, pagePermission(path, false, true)),
      ).toBe(true);
    }
  });
  it("preserves public edition role permissions and administrator access", () => {
    expect(hasPermission(undefined, undefined, "devices.read")).toBe(false);
    const member = {
      ...administrator,
      is_admin: false,
      permissions: ["devices.read"],
    };
    expect(hasPermission(member, undefined, "devices.read")).toBe(true);
    expect(hasPermission(member, undefined, "users.manage")).toBe(false);
    expect(hasPermission(administrator, undefined, "security.manage")).toBe(
      true,
    );
    expect(
      hasPermission(
        { ...member, permissions: ["system.admin"] },
        undefined,
        "roles.manage",
      ),
    ).toBe(true);
  });
});
