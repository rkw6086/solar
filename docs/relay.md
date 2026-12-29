# Solar Relay and Solar Orbit

To let an external MCP client chat with selected Orbits, run the [Solar Relay MCP sidecar](relay-mcp.md). It pairs as a limited agent and never puts decryption keys in Relay.

Solar Relay delivers encrypted messages between paired devices. Solar desktop pairs from **Connections** and can chat with Orbits hosted by other paired devices. Solar Orbit runs the Solar engine in a headless Linux container and uses its own data volume. The native mobile pairing screen scans QR codes.

Renamed Solar clients can still talk to a pre-rename Sprite host. Orbit names remain the canonical wire format. The Sprite dialect is transitional compatibility so a phone or other updated client can list and use companions on a desktop that has not been updated yet. Clients accept Sprite names, Orbit names, or both. History and other unstructured `State` details keep both names. Typed requests to an unmodified pre-rename host still use only the old Sprite names, because that host rejects unknown Orbit fields. Pairing, membership certificates, and envelope signatures are unchanged. Relay only forwards signed envelopes and does not need a new build for this dialect. Do not approve an MCP agent or enroll a container Orbit while a device on that Relay has shown Sprite dialect or a version below 2.0: those memberships use `agent` and `orbit` roles the older host cannot read, and revoked records stay in the roster. Solar remembers that evidence if the old host later goes offline, and clears it after the host reports an update. If a device version is unknown or unreachable, Solar warns and lets you continue. A pending MCP agent pairing request also prevents that host from reading the pending-pairing list. Update the host first. Remove the Sprite compatibility path in a later release after those hosts are gone.

## Docker Compose

With Docker Compose installed, start Relay and an unpaired Orbit.

```sh
docker compose --profile orbit up --build -d
curl --fail http://localhost:8080/healthz
```

Relay publishes loopback port 8080 by default. For remote access, put it behind an HTTPS reverse proxy. In the sample overrides, replace `https://solar.example.net` with your public URL and create the bind-mount directories with UID/GID 10001 ownership and mode 0700. Start the services with both Compose files.

```sh
docker compose -f compose.yaml -f compose.override.example.yaml --profile orbit up -d
```

The sample maps host port 9080 to Relay and replaces the three named volumes with host directories. Compose's `!override` tag requires Compose 2.24.4 or newer. Service names are `relay`, `orbit`, and `client`. Keep the owner client volume on an operator-controlled host in production. For a separate Compose project running only `orbit`, give it the public address as both `SOLAR_RELAY_PUBLIC_URL` and `SOLAR_ORBIT_TRANSPORT_URL`. Use a different project and volume for each Orbit.

| Setting | Purpose |
| --- | --- |
| `SOLAR_RELAY_BIND_ADDRESS`, `SOLAR_RELAY_HOST_PORT` | Host address and port to publish |
| `SOLAR_RELAY_PUBLIC_URL` | Canonical URL used for pairing and request signatures |
| `SOLAR_ORBIT_TRANSPORT_URL` | Optional separate route to Relay, such as the Compose service address |
| `SOLAR_ORBIT_ALLOW_HTTP` | Set to `false` for HTTPS-only transport. Default Compose allows HTTP within its private network for local testing |
| `SOLAR_RELAY_IMAGE`, `SOLAR_ORBIT_IMAGE` | Container tags or digests to pull |
| Compose `volumes` or a bind mount | Persistent Relay queue, individual Orbit engine data, or client identity |
| `SOLAR_RELAY_MAX_INBOX_MESSAGES`, `SOLAR_RELAY_MAX_INBOX_MIB`, `SOLAR_RELAY_MAX_DEVICES` | Relay's per-device queue and membership limits. Set through the Relay service environment |
| `SOLAR_ORBIT_NAME`, `SOLAR_ORBIT_MODEL`, `SOLAR_ORBIT_PROVIDER_URL` | Orbit name, model, and OpenAI-compatible API endpoint |
| `SOLAR_ORBIT_API_KEY_FILE` | Path to a mounted model provider key, when needed |
| `SOLAR_ORBIT_MCP_CONFIG_FILE` | Path to a mounted MCP JSON configuration |
| `SOLAR_ORBIT_AUTONOMY` | Default `workspace` requests approval for shell and other sensitive tools. Set through the Orbit service environment |

## Configure a container Orbit

You can start a container without a model or key. Once the owner enrolls it, any currently paired desktop or phone on that Relay can open its Orbit settings, edit the profile and permissions, and configure the Orbit’s own AI connection. Update older container images first. Orbits shared from another desktop keep their configuration on that desktop.

Choose **OpenAI-compatible** or **LiteLLM**, enter the model ID and a base URL reachable from the container, then supply an API key if the provider needs one. Use HTTPS for credentials. The Relay delivers settings through an encrypted message addressed to that worker. Only the worker stores the provider key. A saved key indicates that a credential is present. Send a test message to verify that the provider and model accept it.

Leave the key field empty to keep the saved key for the same provider and endpoint. When changing providers or endpoints, enter a replacement key or explicitly clear the old one. Changing the model or credentials may interrupt work in progress. If another device has already saved an edit or the container restarted, reopen the settings to load the latest version.

The worker also controls how it receives messages while busy. **Queue** waits for its current work in the thread to finish. **Steer** interrupts the current tool and sends the correction to the Orbit. This choice applies to everyone messaging that container.

Until the first in-app save, the environment values above provision the Orbit on startup. After that, the persistent volume supplies its profile, permissions, model, endpoint and credentials across restarts and image upgrades. Rotate the key in the Orbit’s settings from then on. The trust, Relay and MCP configuration still come from the deployment. Keep one private volume per Orbit.

## Pair a device in Solar

For the first owner, open the private setup link supplied by the Relay administrator. The setup page displays a QR code and a **Copy setup link** button. On desktop, paste the link in **Connections → Solar Relay**. On mobile, open Solar and tap **Scan pairing QR**. The first claim sets the owner for future requests.

To add a device, open **Add a device** on any approved Solar desktop or phone. Scan its QR code in Solar, paste the copied pairing link, or enter the Relay’s HTTPS address in **Connections**. Both devices display a code. Check that all groups match and approve the request on the paired device. If the new device started with a plain address, enter the matching code there as well. Requests expire after ten minutes.

To connect Solar to another Relay, select **Add another Relay** under **Relay connection** in desktop Connections or phone Settings. Pick a saved Relay from the same control when you want to copy its link or approve a device. Each Relay has its own pairing keys and membership.

Update Relay and the Solar apps to approve requests from any paired device. Older builds can continue using grants signed directly by the original owner. Update a desktop, phone, or container before using it with a device approved by another paired user device.

Back up the owner’s Solar data before resetting or deleting that installation. The original owner can revoke or restore user device access and enroll headless Orbits. Revocation also disables devices whose approvals depend on that grant. The owner can restore those devices individually.

### Terminal access

Sharing an Orbit leaves terminal access off. A Mac or Linux host can [allow a terminal for an individual Orbit and Relay](user-guide.md#open-a-terminal). This grants shell access under the host account to all paired user devices on that Relay. Only enable it on a Relay whose current and future user devices you trust with that access.

The host controls [shell access](user-guide.md#choose-shell-access) separately for terminals and Orbit commands. Paired terminals use the sandbox by default. Choosing **Account access** for terminals lets all authorized terminal users reach the host account’s files, including blocked projects and credentials. Changing the terminal mode closes that Orbit’s current sessions. Pairing alone never enables terminal access.

The client sends terminal requests over the existing encrypted mailbox. The host checks the pairing, shared Orbit, request expiry, session owner, input sequence, and output cursor. A new pairing on the same host requires fresh consent. Each device has a separate shell. Docker workers, Teams, and model tools cannot open a terminal through this interface.

### Browser handoffs

A desktop Orbit opens [visible Chrome on its own computer](user-guide.md#orbit-browsing). Paired devices can answer a handoff request in chat after someone completes the step on the host. The Relay carries that approval. Solar does not stream the window, keyboard, mouse or clipboard. Old viewer grants do not grant tunnel access.

Solar encrypts the mailbox payload for the intended device with the hybrid ML-KEM-768 and X25519 recipient type in [age](https://age-encryption.org/v1). Device authentication uses Ed25519 signatures. Relay routing metadata, including device identifiers and message sizes, remains visible. Encryption ends at the paired devices. The browser’s requests to a site rely on that site’s transport security. An HTTP page can expose entered data on the host network.

### Browser tunnel

**Browser tunnel** is a separate, optional grant for a shared Orbit on a desktop host. A paired desktop runs its own browser profile. [Android 10 and later](mobile.md#android-browser-vpn) can select one local browser app with Android’s VPN permission. The host resolves the requested names and connects to permitted destinations from its network. Host cookies and passwords stay on the host. Enable this only for trusted Relay members and on a trusted computer. On desktop, other local processes may be able to use the loopback proxy while the tunnel is open. Android checks the selected browser’s UID on every proxy connection. Prefer **Allowed hosts** and include any identity providers and supporting domains the site needs. The host checks connection targets and ports. It cannot inspect encrypted site traffic.

1. Upgrade the **Relay** image first, preserving its data volume. Chat and terminal clients can continue using the mailbox. No re-pairing is needed.
2. Route `GET /v1/browser-stream` on the existing public HTTPS host to the same Relay instance as the mailbox. Keep the signed query string and `X-Solar-*` device headers intact. Enable HTTP/1.1 WebSocket upgrades upstream, including the `Upgrade` and `Connection` headers. Disable caching and buffering on this route. Allow at least 60 seconds of idle time at the reverse proxy. The standard Compose and Helm configurations need no extra port. Both devices make outbound connections.
3. Update the host and client apps, then enable **Browser tunnel** for the intended Orbit and Relay on the host. Leave the host awake with Solar running. Docker Orbits cannot join this channel. If chat works but the tunnel fails to open, check the Relay version and look for HTTP `101 Switching Protocols` from each device at the proxy. A `404` can indicate the older image or a missing route.

The Relay matches two different approved user devices, each naming the other in a signed request. The second device has 30 seconds to join. Solar delivers fresh directional keys through the encrypted mailbox and protects browser traffic with XChaCha20-Poly1305. The Relay forwards opaque binary messages up to 256 KiB each and retains no browser traffic. It sees device and session IDs, timing, and message sizes. It keeps a digest of each spent session ID for the eight-hour lifetime to reject reuse across restarts.

Each device can have four concurrent sessions, with 32 total on one Relay. A session ends after 15 minutes without traffic or eight hours at most. A disconnect, Relay restart or membership revocation also ends the session. Reconnect to start a fresh one. The Relay tests cover a full 256 KiB frame, mismatched peers, session reuse, and revocation of both waiting and connected devices.

### Use Orbits from another computer

Install a Solar build with remote Orbit sharing on both computers and pair them with the same Relay. In an Orbit’s settings, use **Relay sharing** to choose which Relays can open its direct chats. New Relay connections start with private Orbits. Solar preserves access for existing enabled Orbits when upgrading a previously paired desktop. Shared Orbits appear in **Solar system**, **Direct messages** and **Your Orbits**, labeled with their Relay. Open one to chat, attach or download files, browse its threads, stop or resume work, and respond to tool approval requests.

Open **Relay sharing** from an Orbit card’s actions menu to change its access on each Relay. On a paired desktop, **Memory** and **Skills** show records from online Orbit hosts with a **Remote** badge. An item assigned to several Orbits appears only when all of them are shared on that Relay. Edit or delete those items on their host.

Paired desktops show shared routines under **Routines**. On phones, tap the Orbit name at the top of a chat to open its routines, memories, skills, and secret references. **Run history** opens retained routine chats. Solar labels this data **Remote**. Manage the schedule on the Orbit’s host.

Select the current goal banner or **Tasks** to [review goals and progress](user-guide.md#track-work-by-goal). Remote goal lists are read-only. The host includes only goals and thread links available to the shared Orbit or Team. Each update includes up to 2 MiB of task data, starting with the current goal. If Solar shows a partial list, open **Tasks** on the host desktop to see the rest. Older hosts may show a single checklist until updated.

**Secrets** supports [managing and viewing Orbit credentials](user-guide.md#manage-orbit-secrets) on paired desktops and phones. Every approved user device with management access can reveal passwords and text, download files and generate current codes for entries granted only to that Orbit, including existing entries. Share Orbits only with trusted users. The inventory lists references and filenames for downloadable files. The client requests each value separately over the encrypted connection. The host verifies the current grant, type and revision before responding. Saved OTP setup keys stay on the host. Team chats and other Orbit workers cannot request these values. Update both the client and host desktop or container.

The desktop **Projects** page lists projects attached to shared Orbits, and its **Diffs** tab shows current file changes grouped by Orbit. On phones, open the Orbit’s details from its chat and choose **Projects**. A Remote review shows changes in that Orbit’s managed Git checkout or in shared working-folder files that Solar observed the Orbit editing. Refresh the review to see newer edits. Project access and checkout settings are managed on the host.

Use **Team Relay sharing** in a Team’s chat header to pick its Relays. Solar asks before granting access to a private member’s direct chats. The Team’s name, objective, and history are then available to paired devices on that Relay. A Team becomes unavailable through the Relay if any of its members loses access there.

Use **Delete team chat** in Team settings on the host to remove a Team and its conversation history. The host also removes the Team from shared Relay inventories.

Work runs on the Orbit’s host using that host’s workspace, model connections, and tool permissions. Keep Solar running and the host online while you use its Orbits. Only devices in the Relay’s approved membership can access the shared Orbits.

Paired desktops receive an Orbit’s notifications through Relay. Open a notification to jump to its remote conversation. A desktop that already shows the conversation treats the update as seen on that device.

Use **Sync** under **Settings → Solar Relay** to check for updates right away. The status shows each stage, how many devices are being checked, and how many responded. **Force Resync** can send this computer’s entire shared Orbit list through Relay, rebuild the incoming list from paired devices, or do both. Open remote chats refresh from their hosts. Conversation history and files stay on the Orbit’s host and load as you need them.

### How messages arrive

Devices initiate outbound HTTPS connections. Solar uses signed long polling on `/v2/inbox`. If the inbox is empty, Relay briefly holds the request open and answers when it commits a message for that device. The app then asks again. The phone and computer can both stay behind a firewall. No inbound port or WebSocket configuration is needed on either device.

Upgrade Relay and the participating apps to enable this on both legs of a conversation. Update the Solar Orbit image too if you use a headless host. Older Relays and apps can continue using scheduled inbox checks. Apps recheck support within a minute of normal polling. Allow both `/v1/` and `/v2/` through the reverse proxy, preserve query strings, disable caching and allow more than five seconds for the upstream response.

Each delivery can carry up to 16 encrypted messages within the existing byte limit. A nonempty delivery includes the membership certificates read alongside that mail. The recipient checks the pinned owner, signed grants and previously observed revisions before opening messages. With an older Relay the recipient fetches those certificates separately. A disconnected client can collect unacknowledged messages on its next request.

### Build the phone app

The lightweight phone app pairs with Relay and chats with remote Orbits. See the [Android and iOS Simulator build guide](mobile.md) for SDK setup, installable APKs, and the unsigned Simulator validation workflow. The pairing QR contains an HTTPS Relay address with the owner’s fingerprint or the first-owner setup token.

## Pair and use an Orbit with the CLI

The initial setup link is a one-time bearer secret. Use the operator's terminal for the following commands. The pipe keeps the link out of shell history and terminal output.

```sh
docker compose exec -T relay solar-relay claim-link |
  docker compose run --rm --no-deps -T client claim -

docker compose exec -T orbit solar-orbit init --role orbit |
  docker compose run --rm --no-deps -T client invite - |
  docker compose exec -T orbit solar-orbit trust -
```

The public `/setup` URL shows whether the Relay has been claimed. The private claim secret is in a URL fragment. To add a CLI client with an owner-signed grant, use `init --role client`, send its public device record to the owner, then pass the owner's pairing record to `trust -` on that client. The CLI owner can revoke a grant with `revoke DEVICE_ID`.

List paired devices with `peers` and substitute the Orbit's device ID in the subsequent commands.

```sh
docker compose run --rm --no-deps -T client peers
docker compose run --rm --no-deps -T client ping ORBIT_ID
docker compose run --rm --no-deps -T client send ORBIT_ID "Summarize this document"
docker compose run --rm --no-deps -T client watch
```

To attach a file, mount its folder read-only in the client container and pass the in-container path with `send --file`. The `status`, `approve`, `task`, and `download` commands accept `--help` for their arguments. Configure a model and provider key before sending chat requests.

## Kubernetes and Helm

### Deploy from the desktop

**Connections → Kubernetes Orbits** on the Relay owner’s computer can create an independent Orbit in an existing namespace. Solar reads local context names from kubectl. **Find Orbits** contacts only the selected context, using that context’s normal authentication. A configured credential plugin may prompt for login. For startup checks, Solar saves only the context name and namespace in its settings. Remove a scope under **Checked at startup** to stop checking it.

The desktop needs permission to list and read Deployments. Enrollment also needs permission to create a Deployment, create and read persistent volume claims, patch and watch Deployments, discover pods and run commands in the new Orbit pod. Use a namespace with a default storage class that can supply 10 GiB of ReadWriteOnce storage. The pod needs outbound access to the Relay URL and the cluster must be able to pull from GHCR. Solar uses the worker’s public identity to enroll it and supplies the Relay’s public trust record. The private identity stays on the worker volume.

If rollout or pairing stops midway, use **Find Orbits** in the same context and namespace. Check storage provisioning and image pulls, then use **Finish pairing** with the same owner Relay. Solar verifies the original Deployment identity before proceeding.

**Upgrade** targets a single Solar Deployment with a single replica and the Recreate strategy. It changes only the Orbit image after checking the workload ID and current image. The desktop uses its numbered release tag or its exact beta commit. For digest-pinned images Solar may read public image metadata from GHCR to identify the commit. Solar recognizes lower numbered releases and up to 256 recent ancestor commits. For an unknown revision, review the current and target images manually. If Helm manages the Deployment, also update `orbit.image` in your values file to keep the change on subsequent Helm releases.

### Deploy with Helm

The generic chart starts one Relay and optionally one Orbit or MCP sidecar. They use single-writer persistent storage, an unprivileged runtime, and a private writable data directory. Set the ingress, images, storage, and optional Orbit or MCP settings in an override file. [Helm chart](../deploy/helm/solar) Enable `mcp.enabled` to run the sidecar. `/mcp`, `/oauth`, and the OAuth discovery paths are published on the Relay ingress when `mcp.ingress.enabled` is true, which is the default. Set `mcp.ingress.enabled` to `false` to keep the sidecar on its ClusterIP Service only. When MCP ingress is enabled, the chart sets `SOLAR_RELAY_MCP_PUBLIC_URL` from `ingress.host` and TLS, unless `mcp.publicUrl` is set. A static Bearer token Secret is optional when OAuth is enabled. Set `mcp.authTokenSecret` only if headless clients need `mcp.authTokenKey` (default `auth-token`). If `mcp.allowedHosts` is empty and MCP ingress is enabled, the chart sets `SOLAR_RELAY_MCP_ALLOWED_HOSTS` to `ingress.host`.

```yaml
relay:
  image: ghcr.io/rkw6086/solar-relay:beta
  imagePullPolicy: Always
  publicUrl: https://solar.example.net
  persistence:
    storageClassName: my-storage-class
    size: 8Gi

orbit:
  enabled: true
  image: ghcr.io/rkw6086/solar-orbit:beta
  imagePullPolicy: Always
  name: Research Orbit
  model: my-model-id
  apiKeySecret: solar-model-key
  persistence:
    existingClaim: research-orbit-data

mcp:
  enabled: true
  image: ghcr.io/rkw6086/solar-mcp:beta
  imagePullPolicy: Always
  ingress:
    enabled: true

ingress:
  enabled: true
  className: nginx
  host: solar.example.net
  tls:
    enabled: true
    secretName: solar-tls
```

```sh
helm upgrade --install solar ./deploy/helm/solar \
  --namespace solar --create-namespace --wait -f solar-values.yaml
```

`ingress.annotations` accepts your controller's annotations. For a URL subpath, set both `ingress.path` and the same prefix in `relay.publicUrl`, and configure the proxy to strip the prefix before forwarding. Prefer a dedicated HTTPS hostname. The proxy must accept request bodies of 24 MiB. `relay.servicePort` and `relay.port` set the service and container ports. Change `persistence.mountPath` and the corresponding `dataDirectory` together to choose a different mount and private data subdirectory. Set `persistence.existingClaim` to reuse an existing PVC. Single-writer Relay storage is retained on Helm uninstall.

To pair, pipe `kubectl -n solar exec deploy/solar-relay -- solar-relay claim-link` into an owner client on an operator-controlled system. The Orbit's pairing commands are `kubectl -n solar exec deploy/solar-orbit -- solar-orbit init --role orbit` and `kubectl -n solar exec -i deploy/solar-orbit -- solar-orbit trust -`. Reference existing Secrets through `orbit.apiKeySecret`, `orbit.trustSecret`, `orbit.mcpConfigSecret`, and optional `mcp.authTokenSecret`. Their default data keys are `api-key`, `trust.json`, `mcp.json`, and `auth-token`. Keep secret contents out of override files.

For more Orbits, install a separate release per Orbit with `relay.enabled: false`, `orbit.enabled: true`, and `orbit.relayUrl` set to the existing Relay. Each release gets its own PVC and device identity.

## Registry releases

The container workflow builds for Linux amd64 and arm64. Main publishes a moving `beta` and a commit-specific tag. Version tags publish the same numbered tags and an OCI Helm chart. Container images and chart versions are listed on the workflow's summary. Public packages can be pulled without credentials once their package visibility is set to public.

```sh
SOLAR_RELAY_IMAGE=ghcr.io/rkw6086/solar-relay:beta \
SOLAR_ORBIT_IMAGE=ghcr.io/rkw6086/solar-orbit:beta \
SOLAR_RELAY_MCP_IMAGE=ghcr.io/rkw6086/solar-mcp:beta \
  docker compose --profile orbit --profile mcp pull

helm show values oci://ghcr.io/rkw6086/charts/solar --version CHART_VERSION
```

Pin the numbered tag or digest for repeatable deployments. Back up Relay's PVC and the owner and Orbit volumes separately. Preserve the owner private identity when restoring or migrating. Once another paired device approves a pairing, keep the Relay on a version that supports delegated grants so it can read the stored certificates.

## Security model

Payloads use age hybrid X25519 and ML-KEM-768 encryption. Device identity, membership, and requests use Ed25519 signatures. Relay stores ciphertext with routing metadata and can see message size, timing, device identifiers, and network connections. Recipients verify sender signatures and a signed membership chain rooted at the pinned owner. Paired user devices sign approvals for specific pairing requests, and each approval remains valid while its issuer grant remains active. TLS protects pairing and transport. The model provider receives the inputs needed for inference from the Orbit. Back up and protect endpoint keys and workspaces as you would the original conversation data.

The post-quantum component protects payload key exchange. Ed25519 remains a classical signature scheme. Devices reject attempts to roll back a membership revision they have already seen. They rely on Relay to deliver new revocations. Removing a device cannot erase information it already received. Solar uses long-lived device keys, so keep endpoint backups private. Use separate Relays for groups that should have different access to shared chats.
