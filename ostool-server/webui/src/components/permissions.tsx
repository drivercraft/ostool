import { createContext, useContext, type ReactNode } from "react";
import type { AuthUser } from "@/types/api.generated";
export function hasPermission(
  user: AuthUser | undefined,
  trusted: readonly string[] | undefined,
  code: string,
) {
  if (trusted) return trusted.includes(code);
  return (
    !!user?.is_admin ||
    !!user?.permissions?.includes("system.admin") ||
    !!user?.permissions?.includes(code)
  );
}
const Context = createContext<{
  can: (code: string) => boolean;
  user?: AuthUser;
  local: boolean;
}>({
  can: () => false,
  local: true,
});
export function PermissionsProvider({
  user,
  local,
  trusted,
  children,
}: {
  user?: AuthUser;
  local: boolean;
  trusted?: readonly string[];
  children: ReactNode;
}) {
  const can = (code: string) =>
    hasPermission(user, local ? (trusted ?? []) : undefined, code);
  return (
    <Context.Provider value={{ can, user, local }}>{children}</Context.Provider>
  );
}
export const usePermissions = () => useContext(Context);
