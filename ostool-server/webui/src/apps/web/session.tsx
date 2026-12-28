import {
  createContext,
  useContext,
  useEffect,
  useState,
  type ReactNode,
} from "react";
import { api } from "@/api/resources";
import { type AuthUser } from "@/types/api.generated";
import { account, useAccountResource } from "@/api/events";
import { useEdition } from "@/edition";
import { sessionSignalKey } from "@/auth-session";

const SessionContext = createContext<{
  user?: AuthUser;
  checking: boolean;
  error: string;
}>({ checking: true, error: "" });
export function SiteSessionProvider({ children }: { children: ReactNode }) {
  const publicEdition = useEdition().enabled;
  const [session, setSession] = useState<{
    user?: AuthUser;
    checking: boolean;
    error: string;
  }>({ checking: true, error: "" });
  const profile = useAccountResource("profile");
  useEffect(() => {
    let generation = 0;
    let active = true;
    const load = async () => {
      const current = ++generation;
      if (!publicEdition) {
        account.setScope("site");
        setSession({ checking: false, error: "" });
        return;
      }
      // An initial sign-in stays pending until its identity loads; token refresh
      // for an existing user preserves the mounted editing page.
      setSession((previous) => ({
        ...previous,
        checking: !previous.user,
        error: "",
      }));
      try {
        const user = await api.me();
        if (active && current === generation) {
          account.setScope("account", user.id);
          setSession({ user, checking: false, error: "" });
        }
      } catch (error) {
        if (active && current === generation) {
          const expired =
            error instanceof Error && "status" in error && error.status === 401;
          if (expired) {
            account.setScope("site");
            setSession({ checking: false, error: "" });
          } else {
            setSession((previous) => ({
              ...previous,
              checking: false,
              error:
                error instanceof Error ? error.message : "无法读取登录状态",
            }));
          }
        }
      }
    };
    const changed = (event: Event) => {
      if (
        event instanceof StorageEvent &&
        event.key !== null &&
        event.key !== sessionSignalKey("website")
      )
        return;
      void load();
    };
    void load();
    window.addEventListener("ostool:auth", changed);
    window.addEventListener("storage", changed);
    return () => {
      active = false;
      ++generation;
      window.removeEventListener("ostool:auth", changed);
      window.removeEventListener("storage", changed);
    };
  }, [publicEdition]);
  return (
    <SessionContext.Provider
      value={{
        ...session,
        user:
          session.user && profile?.id === session.user.id
            ? { ...session.user, ...profile }
            : session.user,
      }}
    >
      {children}
    </SessionContext.Provider>
  );
}
export const useSiteSession = () => useContext(SessionContext);
