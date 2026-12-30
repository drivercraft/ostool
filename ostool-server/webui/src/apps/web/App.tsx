import {
  SiteSettingsProvider,
  useSiteSettings,
} from "@/components/site-settings";
import { NotFound } from "@/components/not-found";
import { useEffect } from "react";
import {
  BrowserRouter,
  Navigate,
  Outlet,
  Route,
  Routes,
  useLocation,
} from "react-router-dom";
import { EditionProvider, useEdition } from "@/edition";
import MemberWorkspace from "@/apps/web/pages/MemberWorkspace";
import DeviceDetail from "@/apps/web/pages/DeviceDetail";
import RentalRequest from "@/apps/web/pages/RentalRequest";
import { Devices } from "./pages/Devices";
import { Docs } from "./pages/Docs";
import { About } from "./pages/About";
import { Login } from "./pages/Login";
import Home from "@/apps/web/pages/Home";
import {
  PublicLayout,
  SiteScrollRestoration,
} from "@/apps/web/components/site-layout";
import { SiteSessionProvider } from "@/apps/web/session";
import { ThemeProvider } from "next-themes";
import { Toaster } from "@/components/ui/sonner";
import { SecurityVerification } from "@/components/security-verification";

export default function PublicApp() {
  return (
    <ThemeProvider
      attribute="class"
      defaultTheme="system"
      enableSystem
      storageKey="ostool.web.theme"
      nonce={
        document.querySelector<HTMLMetaElement>('meta[name="csp-nonce"]')
          ?.content
      }
      disableTransitionOnChange
    >
      <EditionProvider>
        <SiteSettingsProvider>
          <SiteSessionProvider>
            <SecurityVerification />
            <div className="site-root">
              <PublicRoutes />
            </div>
          </SiteSessionProvider>
        </SiteSettingsProvider>
      </EditionProvider>
      <Toaster />
    </ThemeProvider>
  );
}
function LegalPage() {
  const view = useSiteSettings(),
    privacy = useLocation().pathname.endsWith("/privacy"),
    s = view.settings;
  useEffect(() => {
    document.title =
      (privacy ? s.privacy_title : s.terms_title) + " · " + s.name;
  }, [privacy, s]);
  const published = privacy
    ? view.privacy_published_at
    : view.terms_published_at;
  const contact = privacy
    ? s.privacy_contact_email || s.support_email
    : s.support_email;
  return (
    <main className="legal-reader">
      <h1>{privacy ? s.privacy_title : s.terms_title}</h1>
      <p className="muted">
        版本 {privacy ? view.privacy_version : view.terms_version}
        {published ? " · " + new Date(published).toLocaleDateString() : ""}
      </p>
      <article>{privacy ? s.privacy_body : s.terms_body}</article>
      {contact && (
        <p>
          联系邮箱：
          <a href={"mailto:" + contact}>{contact}</a>
        </p>
      )}
    </main>
  );
}
function PublicRoutes() {
  const publicEdition = useEdition().enabled;
  return (
    <BrowserRouter>
      <SiteScrollRestoration />
      <Routes>
        <Route path="/" element={<Home />} />
        <Route path="/devices" element={<Devices />} />
        <Route
          path="/devices/:boardId"
          element={
            <PublicLayout>
              <DeviceDetail />
            </PublicLayout>
          }
        />
        <Route path="/docs" element={<Docs />} />
        <Route path="/about" element={<About />} />
        <Route
          element={
            publicEdition ? (
              <PublicLayout>
                <Outlet />
              </PublicLayout>
            ) : (
              <Navigate replace to="/" />
            )
          }
        >
          <Route path="/legal/terms" element={<LegalPage />} />
          <Route path="/legal/privacy" element={<LegalPage />} />
          <Route path="/login" element={<Login />} />
          <Route path="/password-reset" element={<Login />} />
          <Route path="/register" element={<Login />} />
          <Route path="/rental-request" element={<RentalRequest />} />
          <Route path="/account/*" element={<MemberWorkspace />} />
        </Route>
        <Route
          path="*"
          element={
            <PublicLayout>
              <main className="public-inner-page">
                <NotFound />
              </main>
            </PublicLayout>
          }
        />
      </Routes>
    </BrowserRouter>
  );
}
