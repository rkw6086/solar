import { lazy, StrictMode, Suspense, useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { installClickSounds } from "./soundEffects";
import { installDiagnostics, reportDiagnostic } from "./diagnostics";
import "./styles.css";

// Each native window loads only its own surface, with common modules shared
// between chunks instead of one large eagerly loaded application bundle.
const App = lazy(() => import("./App").then(module => ({ default: module.App })));
const DesktopWidget = lazy(() => import("./DesktopWidget").then(module => ({ default: module.DesktopWidget })));
const AttentionWidget = lazy(() => import("./AttentionWidget").then(module => ({ default: module.AttentionWidget })));
const RelayPairingPanel = lazy(() => import("./components/RelayPairingPanel").then(module => ({ default: module.RelayPairingPanel })));

function Root() {
  useEffect(installClickSounds, []);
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
  const [type, id] = route.split("/");
  const widget = ["sun", "orbit", "chat", "attention"].includes(type);
  useEffect(() => {
    document.documentElement.classList.toggle("widget-root", widget);
  }, [widget]);
  const surface = type === "attention" ? (
    <AttentionWidget />
  ) : widget ? (
    <DesktopWidget type={type as "sun" | "orbit" | "chat"} spriteId={id} />
  ) : type === "relay-mobile" ? (
    <main className="relay-mobile"><RelayPairingPanel mobile /></main>
  ) : (
    <App />
  );
  return <Suspense fallback={widget ? null : <div className="startup-black" aria-busy="true" />}>{surface}</Suspense>;
}

installDiagnostics();

createRoot(document.getElementById("root")!, {
  onUncaughtError: (error) => reportDiagnostic("react_error", error),
  onCaughtError: (error) => reportDiagnostic("react_error", error),
  onRecoverableError: (error) => reportDiagnostic("react_error", error),
}).render(
  <StrictMode>
    <Root />
  </StrictMode>,
);
