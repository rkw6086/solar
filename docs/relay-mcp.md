# Solar Relay MCP

Solar Relay MCP is a companion service for `solar-relay`. It pairs with Solar as a limited **Agent** device, decrypts only its own mailbox, and serves MCP over HTTP at `/mcp`. The Relay itself never holds decryption keys. The sidecar has no standalone web UI.

## Connect an MCP client

Set `SOLAR_RELAY_MCP_PUBLIC_URL` to the public origin, for example `https://solar.example`. Pair the sidecar with Solar first. Then add `https://solar.example/mcp` in Grok Bot or any standard MCP client. The client discovers OAuth, opens a sign-in page, and waits while you approve that client's own one-time confirmation code in Solar.

1. Start Relay and the MCP sidecar with a public URL, a static Bearer token, or both.
2. Pair the sidecar with Solar. In Solar, open **Connections** and approve the MCP agent pairing request. Until that pairing finishes, `/oauth/authorize` returns HTTP 503 and does not show a pairing code or start an OAuth grant.
3. Add the MCP URL in the client. The browser shows the connecting client name and a confirmation code unique to that sign-in.
4. In Solar, open **Connections**, match the code under **MCP client approvals**, and approve. Approving one code authorizes only that OAuth session.
5. The client receives its own scoped OAuth token. Select the Orbits that agent may use.

A stranger who opens `/oauth/authorize` cannot obtain a token. Every authorization waits for an explicit per-client approval in Solar. `/mcp/pairing` never returns a pairing code without a valid Bearer or OAuth token.

`SOLAR_RELAY_MCP_AUTH_TOKEN` / `SOLAR_RELAY_MCP_AUTH_TOKEN_FILE` remain optional static Bearer tokens for headless or scripted clients. They are not required when OAuth is enabled. The process refuses to start if neither OAuth nor a static token is configured, unless `SOLAR_RELAY_MCP_LOCAL_DEV=true` and `SOLAR_RELAY_MCP_LISTEN` is a loopback address.

## Run with Docker Compose

```sh
export SOLAR_RELAY_MCP_PUBLIC_URL="http://localhost:8081"
docker compose --profile mcp up --build -d
curl --fail http://localhost:8080/healthz
curl --fail http://localhost:8081/healthz
curl --fail http://localhost:8081/.well-known/oauth-protected-resource
```

For a headless client, you can still set a static token:

```sh
export SOLAR_RELAY_MCP_AUTH_TOKEN="$(openssl rand -hex 32)"
curl --fail -H "Authorization: Bearer ${SOLAR_RELAY_MCP_AUTH_TOKEN}" \
  http://localhost:8081/mcp/pairing
```

The MCP service listens on port 8081 by default. Put `/mcp`, `/oauth`, and the OAuth discovery paths on the same public HTTPS host as Relay with a reverse proxy, or call the sidecar directly. Keep the MCP data volume private: it stores the agent identity, pending pairing request, registered OAuth clients, and token hashes. `/healthz` stays unauthenticated for probes and returns only `{"status":"ok"}`.

Published images use `ghcr.io/rkw6086/solar-mcp`. Compose builds the same image locally as `solar-mcp:local`.

| Setting | Purpose |
| --- | --- |
| `SOLAR_RELAY_MCP_RELAY_URL` | Relay address used for pairing and mailbox traffic |
| `SOLAR_RELAY_MCP_DATA_DIR` | Private identity, trust, pairing, and OAuth records |
| `SOLAR_RELAY_MCP_LISTEN` | Bind address. Default `0.0.0.0:8081` |
| `SOLAR_RELAY_MCP_PUBLIC_URL` | Public origin used for OAuth discovery and redirects, for example `https://solar.example` |
| `SOLAR_RELAY_MCP_ALLOW_HTTP` | Allow HTTP Relay URLs for local testing |
| `SOLAR_RELAY_MCP_WEBHOOK_URL` | Optional metadata-only callback when an approval becomes stand-in eligible |
| `SOLAR_RELAY_MCP_ALLOWED_HOSTS` | Comma-separated Host values accepted by the MCP HTTP transport |
| `SOLAR_RELAY_MCP_AUTH_TOKEN` | Optional static Bearer token for `/mcp` and `/mcp/pairing` |
| `SOLAR_RELAY_MCP_AUTH_TOKEN_FILE` | Path to a file containing the static Bearer token. Use this or `SOLAR_RELAY_MCP_AUTH_TOKEN`, not both |
| `SOLAR_RELAY_MCP_LOCAL_DEV` | Set to `true` only for unauthenticated loopback development |

Unauthenticated `/mcp` requests return `401` with `WWW-Authenticate: Bearer resource_metadata="<public_url>/.well-known/oauth-protected-resource"` when OAuth is enabled.

## Pair the agent

1. Start Relay and the MCP sidecar.
2. If you use a static token, call `/mcp` or `/mcp/pairing` with `Authorization: Bearer <token>`. Until the owner approves pairing, the sidecar returns the confirmation code and `awaitingApproval`. Pair the sidecar in Solar before any OAuth client sign-in.
3. In Solar, open **Connections**, compare the code, and approve the MCP agent.
4. After pairing, each OAuth client sign-in shows a separate confirmation code. Approve that code under **MCP client approvals**.
5. Select the Orbits that agent may use. Revoking the agent, or revoking one OAuth client, immediately invalidates the matching access and refresh tokens. Revoking the agent does not disconnect your desktop or phone.

If the sidecar restarts while pairing is still pending, it reloads the saved request from the data volume and keeps serving `/healthz` and `/mcp/pairing`. A Relay `409 Conflict` for an existing pending request does not stop the process; the sidecar retries until that request is approved or expires.

## What the agent can do

Allowed: list selected Orbits, send messages to them, read replies in its own threads, and list pending approvals.

Stand-in: each Orbit can allow a stand-in. Approvals still go to the owner first. After the timeout (15 minutes by default), or immediately when **Away / stand-in active now** is on, the agent can approve or deny an eligible request with a reason. Solar records the agent name and reason.

Hard-blocked on the host: secrets, pairing, permission or role changes, terminals, browser tunnels, and settings.

## MCP tools

- `list_orbits`
- `send_message`
- `read_thread`
- `list_pending_approvals`
- `resolve_approval`

The timeout webhook body contains only `event`, `orbitId`, `approvalId`, and `hostId`.
