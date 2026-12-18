import { lazy, useEffect } from "react";
import { installClickSounds } from "./soundEffects";
// Each native window loads only its own surface, with common modules shared
// between chunks instead of one large eagerly loaded application bundle.
const ViewerWindow = lazy(() => import("./components/ViewerWindow").then(module => ({ default: module.ViewerWindow })));
const App = lazy(() => import("./App").then(module => ({ default: module.App })));
const DesktopWidget = lazy(() => import("./DesktopWidget").then(module => ({ default: module.DesktopWidget })));
const AttentionWidget = lazy(() => import("./AttentionWidget").then(module => ({ default: module.AttentionWidget })));

export function DesktopSurface({ route }: { route: string }) {
  const [type, id] = route.split("/");
  const widget = ["sun", "orbit", "chat", "attention"].includes(type);
  useEffect(installClickSounds, []);
  if (type === "viewer") return <ViewerWindow />;
  return type === "attention" ? <AttentionWidget /> : widget
    ? <DesktopWidget type={type as "sun" | "orbit" | "chat"} spriteId={id} /> : <App />;
}
