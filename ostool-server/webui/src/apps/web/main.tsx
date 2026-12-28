import { QueryClientProvider } from "@tanstack/react-query";
import { account } from "@/api/events";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "@/styles/global.css";
import "@/apps/web/portal.css";
import "@/apps/web/home.css";
import PublicApp from "@/apps/web/App";
import { configureAuthSurface } from "@/auth-session";
configureAuthSurface("website");
createRoot(document.getElementById("app")!).render(
  <StrictMode>
    <QueryClientProvider client={account.client}>
      <PublicApp />
    </QueryClientProvider>
  </StrictMode>,
);
