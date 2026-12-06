async function showPairingCode() {
  const token = new URLSearchParams(location.hash.slice(1)).get("claim");
  if (!token) return;
  const page = new URL(location.href);
  page.hash = "";
  history.replaceState(null, "", page.href);
  if (document.body.dataset.claimed === "true") return;

  const status = document.getElementById("status");
  status.textContent = "Preparing pairing code…";
  try {
    const response = await fetch("v1/setup/qr", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ token }),
      credentials: "omit",
      redirect: "error",
      cache: "no-store",
      referrerPolicy: "no-referrer",
    });
    if (response.status === 409) {
      status.textContent = "This Relay is paired. Use a paired Solar client to add another device.";
      return;
    }
    if (!response.ok) throw new Error("Pairing link rejected");
    const image = document.getElementById("qr");
    const qr = URL.createObjectURL(await response.blob());
    image.addEventListener("load", () => URL.revokeObjectURL(qr), { once: true });
    image.src = qr;
    image.hidden = false;
    status.textContent = "Pair the first Solar device.";
    document.getElementById("instructions").hidden = false;
    const copy = document.getElementById("copy-link");
    const copyStatus = document.getElementById("copy-status");
    const link = new URL(page.href);
    link.search = "";
    link.hash = new URLSearchParams({ claim: token }).toString();
    copy.addEventListener("click", async () => {
      copyStatus.hidden = false;
      try {
        await navigator.clipboard.writeText(link.href);
        copyStatus.textContent = "Setup link copied.";
      } catch {
        copyStatus.textContent = "Could not copy the link. You can still scan the code.";
      }
    });
    copy.hidden = false;
  } catch {
    status.textContent = "Could not open this pairing link. Request a fresh link from your administrator.";
  }
}

void showPairingCode();
