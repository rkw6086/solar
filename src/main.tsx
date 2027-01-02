import { lazy, StrictMode, Suspense, useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { installDiagnostics, reportDiagnostic } from "./diagnostics";
import { startTheme } from "./theme/apply";
import "./theme/theme.css";
import "./styles.css";
import "./theme/redesign.css";

const MobileApp = lazy(() => import("./components/MobileApp").then(module => ({ default: module.MobileApp })));
// The phone distribution never bundles the desktop launcher, widgets, setup or desktop settings.
const Desktop = import.meta.env.VITE_SOLAR_MOBILE === "1" ? undefined : lazy(() => import("./DesktopSurface").then(module => ({ default: module.DesktopSurface })));

function Root() {
  useEffect(() => {
    // A file dropped outside a chat must never navigate the app webview.
    // Chat handlers still receive these events and stage supported files.
    const keepFilesInApp = (event: DragEvent) => {
      if (event.dataTransfer?.types.includes("Files")) event.preventDefault();
    };
    window.addEventListener("dragover", keepFilesInApp);
    window.addEventListener("drop", keepFilesInApp);
    return () => {
      window.removeEventListener("dragover", keepFilesInApp);
      window.removeEventListener("drop", keepFilesInApp);
    };
  }, []);
  const [route, setRoute] = useState(window.location.hash.slice(1));
  useEffect(() => {
    const update = () => setRoute(window.location.hash.slice(1));
    window.addEventListener("hashchange", update);
    return () => window.removeEventListener("hashchange", update);
  }, []);
  const type = route.split("/", 1)[0];
  const mobile = !Desktop || type === "relay-mobile";
  const widget = !mobile && ["sun", "orbit", "chat", "attention"].includes(type);
  useEffect(() => { document.documentElement.classList.toggle("widget-root", widget); }, [widget]);
  return <Suspense fallback={widget ? null : <div className="startup-black" aria-busy="true" />}>
    {mobile ? <MobileApp routeHash={`#${route}`} /> : <Desktop route={route} />}
  </Suspense>;
}

installDiagnostics();
startTheme();

createRoot(document.getElementById("root")!, {
  onUncaughtError: (error) => reportDiagnostic("react_error", error),
  onCaughtError: (error) => reportDiagnostic("react_error", error),
  onRecoverableError: (error) => reportDiagnostic("react_error", error),
}).render(
  <StrictMode>
    <Root />
  </StrictMode>,
);
