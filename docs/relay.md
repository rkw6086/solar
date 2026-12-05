# Solar Relay and Solar Sprite

Solar Relay delivers encrypted messages between paired devices. Solar Sprite runs the Solar engine in a headless Linux container and uses its own data volume. A separate container command acts as the owner or client. This release supports pairing, messaging, activity, thread history, tool approvals, and file attachments through the command line. Desktop and mobile Relay interfaces are a later integration.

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

## Pair and use a Sprite

The initial setup link is a one-time bearer secret. Use the operator's terminal for the following commands. The pipe keeps the link out of shell history and terminal output.

```sh
docker compose exec -T relay solar-relay claim-link |
  docker compose run --rm --no-deps -T client claim -

docker compose exec -T sprite solar-sprite init --role sprite |
  docker compose run --rm --no-deps -T client invite - |
  docker compose exec -T sprite solar-sprite trust -
```

To display a QR code, open the full private setup link in a trusted browser. The regular `/setup` URL shows setup status without exposing the claim secret. The link fragment is excluded from ordinary page requests. After the first successful claim only the owner can enroll and revoke devices. To add a client, use `init --role client`, send its public device record to the owner, then pass the owner's pairing record to `trust -` on that client.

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

Pin the numbered tag or digest for repeatable deployments. Back up Relay's PVC and the owner and Sprite volumes separately. Preserve the owner private identity when restoring or migrating. Losing it leaves the existing Relay unable to enroll a replacement owner.

## Security model

Payloads use age hybrid X25519 and ML-KEM-768 encryption. Device identity, membership, and requests use Ed25519 signatures. Relay stores ciphertext with routing metadata and can see message size, timing, device identifiers, and network connections. Recipients verify owner-signed membership and sender signatures. TLS protects pairing and transport. The model provider receives the inputs needed for inference from the Sprite. Back up and protect endpoint keys and workspaces as you would the original conversation data.
