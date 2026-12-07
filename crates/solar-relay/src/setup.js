function offerLink(link, label, confirmation, instructions) {
  const copy = document.getElementById("copy-link");
  const copyStatus = document.getElementById("copy-status");
  const help = document.getElementById("instructions");
  help.textContent = instructions;
  help.hidden = false;
  copy.textContent = label;
  copy.onclick = async () => {
    copyStatus.hidden = false;
    try {
      await navigator.clipboard.writeText(link.href);
      copyStatus.textContent = confirmation;
    } catch {
      copyStatus.textContent = "Could not copy automatically. Select and copy the link below.";
      const linkField = document.getElementById("pairing-link");
      linkField.value = link.href;
      linkField.hidden = false;
      linkField.select();
    }
  };
  copy.hidden = false;
}

function offerExistingPairing(page, owner) {
  const pinned = typeof owner === "string" && /^[A-Za-z0-9_-]{43}$/.test(owner);
  const link = pinned ? page : new URL(".", page);
  if (pinned) link.hash = new URLSearchParams({ owner }).toString();
  document.getElementById("status").textContent = "Pair another device with Solar.";
  offerLink(
    link,
    pinned ? "Copy pairing link" : "Copy Relay URL",
    pinned ? "Pairing link copied." : "Relay URL copied.",
    "Paste this link in Solar’s Connections screen. Compare the pairing code with an already paired device and approve it there.",
  );
}

async function showPairingOptions() {
  const page = new URL(location.href);
  const fragment = new URLSearchParams(page.hash.slice(1));
  const token = fragment.get("claim");
  const owner = fragment.get("owner");
  page.search = "";
  page.hash = "";
  if (token) history.replaceState(null, "", page.href);
  if (document.body.dataset.claimed === "true") {
    offerExistingPairing(page, token ? null : owner);
    return;
  }
  if (!token) return;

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
      offerExistingPairing(page, null);
      return;
    }
    if (!response.ok) throw new Error("Pairing link rejected");
    const image = document.getElementById("qr");
    const qr = URL.createObjectURL(await response.blob());
    image.addEventListener("load", () => URL.revokeObjectURL(qr), { once: true });
    image.src = qr;
    image.hidden = false;
    status.textContent = "Pair the first Solar device.";
    const link = new URL(page.href);
    link.hash = new URLSearchParams({ claim: token }).toString();
    offerLink(
      link,
      "Copy setup link",
      "Setup link copied.",
      "Paste the setup link in Solar’s Connections screen, or scan the code with Solar on a phone or tablet.",
    );
  } catch {
    status.textContent = "Could not open this pairing link. Request a fresh link from your administrator.";
  }
}

void showPairingOptions();
