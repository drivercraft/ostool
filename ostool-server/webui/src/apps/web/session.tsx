import {
  createContext,
  useContext,
  useLayoutEffect,
  type ReactNode,
} from "react";
import { authSurface } from "@/auth-session";
import { type AuthUser } from "@/types/api.generated";
import {
  account,
  useAccountResource,
  useIdentity,
  accessKey,
} from "@/api/events";
import { useEdition } from "@/edition";
import { ApiRequestError } from "@/api/transport/http";

const SessionContext = createContext<{
  user?: AuthUser;
  checking: boolean;
  error: string;
}>({ checking: true, error: "" });
export function SiteSessionProvider({ children }: { children: ReactNode }) {
  const publicEdition = useEdition().enabled;
  const { data: session, isPending, error } = useIdentity(publicEdition);
  const profile = useAccountResource("profile");
  const expired = error instanceof ApiRequestError && error.status === 401;
  const user = expired
    ? undefined
    : session && profile?.id === session.id
      ? { ...session, ...profile }
      : session;
  const identity = accessKey(user);
  useLayoutEffect(() => {
    // The next scope starts without a profile. Retain changed permissions in
    // the identity query so clearing that profile cannot restore old access.
    if (user && identity !== accessKey(session))
      account.client.setQueriesData(
        { queryKey: [authSurface(), "identity"] },
        user,
      );
    account.setScope(identity ? "account" : "site", identity);
  }, [identity]);
  return (
    <SessionContext.Provider
      key={identity ?? "guest"}
      value={{
        user,
        checking: publicEdition && isPending,
        error: error && !expired ? error.message : "",
      }}
    >
      {children}
    </SessionContext.Provider>
  );
}
export const useSiteSession = () => useContext(SessionContext);
