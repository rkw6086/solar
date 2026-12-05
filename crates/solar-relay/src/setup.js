async function showPairingCode() {
  const token = new URLSearchParams(location.hash.slice(1)).get("claim");
  if (location.hash) history.replaceState(null, "", location.pathname + location.search);
  if (!token || document.body.dataset.claimed === "true") return;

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
    status.textContent = "Scan this code to pair the first Solar device.";
  } catch {
    status.textContent = "Could not open this pairing link. Request a fresh link from your administrator.";
  }
}

void showPairingCode();
