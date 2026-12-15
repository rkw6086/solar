# Solar Relay and Solar Sprite

Solar Relay delivers encrypted messages between paired devices. Solar desktop pairs from **Connections** and can chat with Sprites hosted by other paired devices. Solar Sprite runs the Solar engine in a headless Linux container and uses its own data volume. The native mobile pairing screen scans QR codes.

## Docker Compose

With Docker Compose installed, start Relay and an unpaired Sprite.

```sh
docker compose --profile sprite up --build -d
curl --fail http://localhost:8080/healthz
```

Relay publishes loopback port 8080 by default. For remote access, put it behind an HTTPS reverse proxy. In the sample overrides, replace `https://solar.example.net` with your public URL and create the bind-mount directories with UID/GID 10001 ownership and mode 0700. Start the services with both Compose files.

```sh
docker compose -f compose.yaml -f compose.override.example.yaml --profile sprite up -d
```

The sample maps host port 9080 to Relay and replaces the three named volumes with host directories. Compose's `!override` tag requires Compose 2.24.4 or newer. Service names are `relay`, `sprite`, and `client`. Keep the owner client volume on an operator-controlled host in production. For a separate Compose project running only `sprite`, give it the public address as both `SOLAR_RELAY_PUBLIC_URL` and `SOLAR_SPRITE_TRANSPORT_URL`. Use a different project and volume for each Sprite.

| Setting | Purpose |
| --- | --- |
| `SOLAR_RELAY_BIND_ADDRESS`, `SOLAR_RELAY_HOST_PORT` | Host address and port to publish |
| `SOLAR_RELAY_PUBLIC_URL` | Canonical URL used for pairing and request signatures |
| `SOLAR_SPRITE_TRANSPORT_URL` | Optional separate route to Relay, such as the Compose service address |
| `SOLAR_SPRITE_ALLOW_HTTP` | Set to `false` for HTTPS-only transport. Default Compose allows HTTP within its private network for local testing |
| `SOLAR_RELAY_IMAGE`, `SOLAR_SPRITE_IMAGE` | Container tags or digests to pull |
| Compose `volumes` or a bind mount | Persistent Relay queue, individual Sprite engine data, or client identity |
| `SOLAR_RELAY_MAX_INBOX_MESSAGES`, `SOLAR_RELAY_MAX_INBOX_MIB`, `SOLAR_RELAY_MAX_DEVICES` | Relay's per-device queue and membership limits. Set through the Relay service environment |
| `SOLAR_SPRITE_NAME`, `SOLAR_SPRITE_MODEL`, `SOLAR_SPRITE_PROVIDER_URL` | Sprite name, model, and OpenAI-compatible API endpoint |
| `SOLAR_SPRITE_API_KEY_FILE` | Path to a mounted model provider key, when needed |
| `SOLAR_SPRITE_MCP_CONFIG_FILE` | Path to a mounted MCP JSON configuration |
| `SOLAR_SPRITE_AUTONOMY` | Default `workspace` requests approval for shell and other sensitive tools. Set through the Sprite service environment |

## Pair a device in Solar

For the first owner, open the private setup link supplied by the Relay administrator. The setup page displays a QR code and a **Copy setup link** button. On desktop, paste the link in **Connections → Solar Relay**. On mobile, open Solar and tap **Scan pairing QR**. The first claim sets the owner for future requests.

To add a device, open **Add a device** on any approved Solar desktop or phone. Scan its QR code in Solar, paste the copied pairing link, or enter the Relay’s HTTPS address in **Connections**. Both devices display a code. Check that all groups match and approve the request on the paired device. If the new device started with a plain address, enter the matching code there as well. Requests expire after ten minutes.

To connect Solar to another Relay, select **Add another Relay** under **Relay connection** in desktop Connections or phone Settings. Pick a saved Relay from the same control when you want to copy its link or approve a device. Each Relay has its own pairing keys and membership.

Update Relay and the Solar apps to approve requests from any paired device. Older builds can continue using grants signed directly by the original owner. Update a desktop, phone, or container before using it with a device approved by another paired user device.

Back up the owner’s Solar data before resetting or deleting that installation. The original owner can revoke or restore user device access and enroll headless Sprites. Revocation also disables devices whose approvals depend on that grant. The owner can restore those devices individually.

### Use Sprites from another computer

Install a Solar build with remote Sprite sharing on both computers and pair them with the same Relay. In a Sprite’s settings, use **Relay sharing** to choose which Relays can open its direct chats. New Relay connections start with private Sprites. Solar preserves access for existing enabled Sprites when upgrading a previously paired desktop. Shared Sprites appear under **Direct messages** and **Your Sprites**, labeled with their Relay. Open one to chat, attach or download files, browse its threads, stop or resume work, and respond to tool approval requests.

Open **Relay sharing** from a Sprite card’s actions menu to change its access on each Relay. On a paired desktop, **Memory** and **Skills** show records from online Sprite hosts with a **Remote** badge. An item assigned to several Sprites appears only when all of them are shared on that Relay. Edit or delete those items on their host.

Paired desktops show shared routines under **Routines**. On phones, tap the Sprite name at the top of a chat to open its routines, memories, skills, and secret references. **Run history** opens retained routine chats, and **Tasks** shows the current conversation’s checklist. Solar labels this data **Remote**. Manage the schedule on the Sprite’s host.

**Secrets** shows references granted to shared Sprites. Values and files stay in the host vault. The host checks the Sprite’s grant when it uses a reference in an approved shell command, including from a remote chat.

The desktop **Projects** page lists projects attached to shared Sprites, and its **Diffs** tab shows current file changes grouped by Sprite. On phones, open the Sprite’s details from its chat and choose **Projects**. A Remote review shows changes in that Sprite’s managed Git checkout or in shared working-folder files that Solar observed the Sprite editing. Refresh the review to see newer edits. Project access and checkout settings are managed on the host.

Use **Team Relay sharing** in a Team’s chat header to pick its Relays. Solar asks before granting access to a private member’s direct chats. The Team’s name, objective, and history are then available to paired devices on that Relay. A Team becomes unavailable through the Relay if any of its members loses access there.

Use **Delete team chat** in Team settings on the host to remove a Team and its conversation history. The host also removes the Team from shared Relay inventories.

Work runs on the Sprite’s host using that host’s workspace, model connections, and tool permissions. Keep Solar running and the host online while you use its Sprites. Only devices in the Relay’s approved membership can access the shared Sprites.

Paired desktops receive a Sprite’s notifications through Relay. Open a notification to jump to its remote conversation. A desktop that already shows the conversation treats the update as seen on that device.

Use **Sync** under **Settings → Solar Relay** to check for updates right away. The status shows each stage, how many devices are being checked, and how many responded. **Force Resync** can send this computer’s entire shared Sprite list through Relay, rebuild the incoming list from paired devices, or do both. Open remote chats refresh from their hosts. Conversation history and files stay on the Sprite’s host and load as you need them.

### How messages arrive

Devices initiate outbound HTTPS connections. Solar uses signed long polling on `/v2/inbox`. If the inbox is empty, Relay briefly holds the request open and answers when it commits a message for that device. The app then asks again. The phone and computer can both stay behind a firewall. No inbound port or WebSocket configuration is needed on either device.

Upgrade Relay and the participating apps to enable this on both legs of a conversation. Update the Solar Sprite image too if you use a headless host. Older Relays and apps can continue using scheduled inbox checks. Apps recheck support within a minute of normal polling. Allow both `/v1/` and `/v2/` through the reverse proxy, preserve query strings, disable caching and allow more than five seconds for the upstream response.

Each delivery can carry up to 16 encrypted messages within the existing byte limit. A nonempty delivery includes the membership certificates read alongside that mail. The recipient checks the pinned owner, signed grants and previously observed revisions before opening messages. With an older Relay the recipient fetches those certificates separately. A disconnected client can collect unacknowledged messages on its next request.

### Build the phone app

The lightweight phone app pairs with Relay and chats with remote Sprites. See the [Android beta and iOS Simulator build guide](mobile.md) for SDK setup, installable APKs, and the unsigned Simulator validation workflow. The pairing QR contains an HTTPS Relay address with the owner’s fingerprint or the first-owner setup token.

## Pair and use a Sprite with the CLI

The initial setup link is a one-time bearer secret. Use the operator's terminal for the following commands. The pipe keeps the link out of shell history and terminal output.

```sh
docker compose exec -T relay solar-relay claim-link |
  docker compose run --rm --no-deps -T client claim -

docker compose exec -T sprite solar-sprite init --role sprite |
  docker compose run --rm --no-deps -T client invite - |
  docker compose exec -T sprite solar-sprite trust -
```

The public `/setup` URL shows whether the Relay has been claimed. The private claim secret is in a URL fragment. To add a CLI client with an owner-signed grant, use `init --role client`, send its public device record to the owner, then pass the owner's pairing record to `trust -` on that client. The CLI owner can revoke a grant with `revoke DEVICE_ID`.

List paired devices with `peers` and substitute the Sprite's device ID in the subsequent commands.

```sh
docker compose run --rm --no-deps -T client peers
docker compose run --rm --no-deps -T client ping SPRITE_ID
docker compose run --rm --no-deps -T client send SPRITE_ID "Summarize this document"
docker compose run --rm --no-deps -T client watch
```

To attach a file, mount its folder read-only in the client container and pass the in-container path with `send --file`. The `status`, `approve`, `task`, and `download` commands accept `--help` for their arguments. Configure a model and provider key before sending chat requests.

## Kubernetes and Helm

The generic chart starts one Relay and optionally one Sprite. Both use single-writer persistent storage, an unprivileged runtime, and a private writable data directory. Set the ingress, images, storage, and optional Sprite settings in an override file. [Helm chart](../deploy/helm/solar)

```yaml
relay:
  image: ghcr.io/rkw6086/solar-relay:beta
  imagePullPolicy: Always
  publicUrl: https://solar.example.net
  persistence:
    storageClassName: my-storage-class
    size: 8Gi

sprite:
  enabled: true
  image: ghcr.io/rkw6086/solar-sprite:beta
  imagePullPolicy: Always
  name: Research Sprite
  model: my-model-id
  apiKeySecret: solar-model-key
  persistence:
    existingClaim: research-sprite-data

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

To pair, pipe `kubectl -n solar exec deploy/solar-relay -- solar-relay claim-link` into an owner client on an operator-controlled system. The Sprite's pairing commands are `kubectl -n solar exec deploy/solar-sprite -- solar-sprite init --role sprite` and `kubectl -n solar exec -i deploy/solar-sprite -- solar-sprite trust -`. Reference existing Secrets through `sprite.apiKeySecret`, `sprite.trustSecret`, and `sprite.mcpConfigSecret`. Their default data keys are `api-key`, `trust.json`, and `mcp.json`. Keep secret contents out of override files.

For more Sprites, install a separate release per Sprite with `relay.enabled: false`, `sprite.enabled: true`, and `sprite.relayUrl` set to the existing Relay. Each release gets its own PVC and device identity.

## Registry releases

The container workflow builds for Linux amd64 and arm64. Main publishes a moving `beta` and a commit-specific tag. Version tags publish the same numbered tags and an OCI Helm chart. Container images and chart versions are listed on the workflow's summary. Public packages can be pulled without credentials once their package visibility is set to public.

```sh
SOLAR_RELAY_IMAGE=ghcr.io/rkw6086/solar-relay:beta \
SOLAR_SPRITE_IMAGE=ghcr.io/rkw6086/solar-sprite:beta \
  docker compose --profile sprite pull

helm show values oci://ghcr.io/rkw6086/charts/solar --version CHART_VERSION
```

Pin the numbered tag or digest for repeatable deployments. Back up Relay's PVC and the owner and Sprite volumes separately. Preserve the owner private identity when restoring or migrating. Once another paired device approves a pairing, keep the Relay on a version that supports delegated grants so it can read the stored certificates.

## Security model

Payloads use age hybrid X25519 and ML-KEM-768 encryption. Device identity, membership, and requests use Ed25519 signatures. Relay stores ciphertext with routing metadata and can see message size, timing, device identifiers, and network connections. Recipients verify sender signatures and a signed membership chain rooted at the pinned owner. Paired user devices sign approvals for specific pairing requests, and each approval remains valid while its issuer grant remains active. TLS protects pairing and transport. The model provider receives the inputs needed for inference from the Sprite. Back up and protect endpoint keys and workspaces as you would the original conversation data.

The post-quantum component protects payload key exchange. Ed25519 remains a classical signature scheme. Devices reject attempts to roll back a membership revision they have already seen. They rely on Relay to deliver new revocations. Removing a device cannot erase information it already received. Solar uses long-lived device keys, so keep endpoint backups private. Use separate Relays for groups that should have different access to shared chats.
