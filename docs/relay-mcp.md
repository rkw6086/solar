# Solar Relay MCP

Solar Relay MCP is a companion service for `solar-relay`. It pairs with Solar as a limited **Agent** device, decrypts only its own mailbox, and serves MCP over HTTP at `/mcp`. The Relay itself never holds decryption keys. The sidecar has no standalone web UI.

## Run with Docker Compose

```sh
docker compose --profile mcp up --build -d
curl --fail http://localhost:8080/healthz
curl --fail http://localhost:8081/healthz
```

The MCP service listens on port 8081 by default. Put `/mcp` on the same public HTTPS host as Relay with a reverse proxy, or call the sidecar directly. Keep the MCP data volume private: it stores the agent identity.

| Setting | Purpose |
| --- | --- |
| `SOLAR_RELAY_MCP_RELAY_URL` | Relay address used for pairing and mailbox traffic |
| `SOLAR_RELAY_MCP_DATA_DIR` | Private identity and trust records |
| `SOLAR_RELAY_MCP_LISTEN` | Bind address. Default `0.0.0.0:8081` |
| `SOLAR_RELAY_MCP_ALLOW_HTTP` | Allow HTTP Relay URLs for local testing |
| `SOLAR_RELAY_MCP_WEBHOOK_URL` | Optional metadata-only callback when an approval becomes stand-in eligible |
| `SOLAR_RELAY_MCP_ALLOWED_HOSTS` | Comma-separated Host values accepted by the MCP HTTP transport |

## Pair the agent

1. Start Relay and the MCP sidecar.
2. Connect an MCP client to `/mcp`. Until the owner approves pairing, the sidecar returns the confirmation code.
3. In Solar, open **Connections**, compare the code, and approve the MCP agent.
4. Select the Orbits that agent may use. Revoking the agent does not disconnect your desktop or phone.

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
