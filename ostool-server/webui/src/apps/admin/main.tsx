import { QueryClientProvider } from "@tanstack/react-query";
import { admin } from "@/api/events";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { lazy, Suspense } from "react";
import { isStudio } from "@/api/studio";
const App = lazy(() => (isStudio ? import("./Studio") : import("./App")));
import "@/styles/global.css";
import { configureAuthSurface } from "@/auth-session";
configureAuthSurface("admin");

createRoot(document.getElementById("app")!).render(
  <StrictMode>
    <QueryClientProvider client={admin.client}>
      <Suspense>
        <App />
      </Suspense>
    </QueryClientProvider>
  </StrictMode>,
);
