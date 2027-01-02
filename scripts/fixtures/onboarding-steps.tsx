import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import { Onboarding } from "../../src/onboarding/Onboarding";
import { useProviderLogins } from "../../src/components/ProviderActions";
import { emptyBootstrap, type Bootstrap } from "../../src/types";
import "../../src/styles.css";
import "../../src/theme/theme.css";
import "../../src/theme/redesign.css";

const steps = ["birth", "welcome", "team", "desktop", "connection", "orbit", "workspace", "ready"] as const;
const titles: Record<typeof steps[number], string> = {
  birth: "Solar",
  welcome: "Meet your Orbits",
  team: "How you work together",
  desktop: "At home on your desktop",
  connection: "Choose a connection",
  orbit: "Make an Orbit yours",
  workspace: "Give your work a home",
  ready: "Ready when you are",
};

function expect(check: unknown, why: string) { if (!check) throw new Error(why); }

function visible(el: HTMLElement | null) {
  if (!el) return false;
  const style = getComputedStyle(el);
  const box = el.getBoundingClientRect();
  return style.visibility !== "hidden" && Number(style.opacity) > 0.05 && box.width > 0 && box.height > 0
    && style.color !== style.backgroundColor;
}

function Harness({ step }: { step: typeof steps[number] }) {
  const logins = useProviderLogins(async () => {}, () => {});
  const data: Bootstrap = {
    ...emptyBootstrap,
    settings: { onboardingComplete: false, onboardingStep: step, reducedMotion: true, soundEffects: false },
    orbits: [{ id: "polaris", name: "Polaris", role: "Research", color: "#7da9ce", personality: "Calm", instructions: "", tasks: "Help", model: "demo", providerId: "demo", autonomy: "ask", toolGrants: [], projectIds: [], enabled: true }],
    providers: [{ id: "demo", name: "Demo", kind: "openai", baseUrl: "https://example.test", models: ["demo"], connected: true, experimental: false }],
  };
  return <Onboarding data={data} logins={logins} initialStep={step} refresh={async () => {}} onComplete={() => {}} />;
}

async function check() {
  const root = createRoot(document.getElementById("root")!);
  for (const step of steps) {
    flushSync(() => root.render(<Harness key={step} step={step} />));
    await new Promise(resolve => setTimeout(resolve, 120));
    const heading = [...document.querySelectorAll("h1")].find(el => el.textContent?.trim() === titles[step]) ?? null;
    expect(visible(heading), `${step} did not render a visible heading`);
    expect((document.body.innerText || "").trim().length > 20, `${step} rendered no readable copy`);
    const main = document.querySelector<HTMLElement>(".onboarding-main, .star-birth");
    expect(visible(main), `${step} content stayed hidden`);
  }
  root.unmount();
}

void check().then(() => { document.body.dataset.testResult = "passed"; }, error => { document.body.dataset.testResult = String(error); });
