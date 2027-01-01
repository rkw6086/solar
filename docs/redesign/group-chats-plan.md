# Group chats: removal plan

This plan does not delete team data or backend code. The redesign hides **New team** and the **Teams** heading, and keeps existing team conversations under **Earlier chats** so nothing is stranded. `orbit_delegate` can ask any enabled Orbit; a team roster is no longer required.

This plan covers the later removal, including Ryan’s request to turn useful team history into Orbit memories before archiving the original conversations.

## Where group chats exist today

### UI

- Desktop sidebar: `src/App.tsx` lists Teams and New team. A later UI pass can show **Earlier chats** only when a team conversation already exists.
- Your Orbits: New team button can be removed in that later pass.
- Team create/edit/share/delete: `src/components/TeamForm.tsx` (`create_team`, `update_team`, `delete_team_chat`, `relay_set_team_sharing`).
- Team chat: `src/components/Chat.tsx`, `TeamObjective.tsx`, `TeamMentions.tsx`. Multiple Orbits speak in one transcript.
- Threads browser labels some rows “Team chat”: `src/components/ThreadBrowser.tsx`.
- Remote desktop: `remoteOrbits.ts` `kind: "team"`, `RemoteChat.tsx`.
- Mobile companion: `src/components/MobileApp.tsx`. A later UI pass can list remaining teams under **Earlier chats**.
- Onboarding step “How you work together” is a demo only; it does not create a team.
- Android notifications can open a team chat. Desktop widgets mostly ignore teams.

### Engine

- Predicate: `Conversation::is_team()` in `src-tauri/src/model.rs` (`orbit_ids.len() > 1`, not a main, routine, or child thread). UI equivalent: `isTeamConversation` in `src/components/conversationSidebar.ts`.
- Commands: `create_team`, `update_team`, `delete_team_chat` in `engine.rs` / `desktop.rs`.
- Turn taking: `team_responders`, `admit_team_turn`, `enqueue_team` in `runs.rs` and `chat_schedule.rs`. Lead speaks first unless the user `@` mentions someone.
- Team-only tool: `team_objective` in `team_context.rs`.
- Preview API implements the same commands in `src/api.ts`.

### Storage

Conversation fields: `id`, `title`, `objective`, `orbitIds`, `leadOrbitId`, `projectId`, `createdAt`, plus child-thread fields `parentConversationId`, `parentItemId`, `delegationAncestry`.

SQLite stores conversation JSON in `documents`, messages by `conversation_id`, checklists in `thread_checklists`, and goals per thread. `delete_team_chat` recursively deletes child threads (`store_retention.rs`). Relay sharing records live in `relay_sharing` as `{ orbits, teams, terminals, tunnels }`.

### Relay protocol

`crates/solar-relay-protocol/src/payload.rs`:

- `HostedTeam`, `DiscoverTeams`, `HostTeams`
- `ForTeam { teamId, payload }`
- `Chat.recipientOrbitId` for directed team turns

Hosts answer discovery only for teams the user shared. Members must already be shared Orbits. Nested secrets, terminals, tunnels, and project diffs are rejected inside `ForTeam`.

### Routines

Routines are single-Orbit. They cannot target a team. Folder and completion triggers stay on the owning Orbit.

### MCP

Relay MCP tools are Orbit-only: `list_orbits`, `send_message`, `read_thread`, `list_pending_approvals`, `resolve_approval`. There is no team MCP API. The mailbox dialect still understands `DiscoverTeams` / `ForTeam`.

## How Orbits should collaborate instead

The user talks to one Orbit. That Orbit can already ask another Orbit for help.

1. **`orbit_delegate`** — same conversation. Today the target must already be on the team roster. After removal, allow delegation to any enabled Orbit the user can use. The chat shows a collapsible row: “Working with Halo”, with the request, status, and Halo’s result. The user stays in Polaris’s chat.
2. **`task_delegate`** — child thread for a checklist item. The parent chat already shows “Work in a task thread”. Keep that, and surface the same collapsible activity in the parent transcript so the user does not have to hunt through Threads.
3. Settings already include `autoDelegateTasks` and `maxConcurrentSubagents`. Keep those as the collaboration controls.

The lead/roster/@mention model goes away. If two Orbits need a shared project, they use project access and memories, not a group room.

## Convert team history into Orbit memories, then archive

Ryan asked that existing team or group chat data be converted into memories for each participating Orbit, then the original group conversations archived with no data loss.

### Which data

For each team conversation, including its child task threads:

- Title, objective, project, member list, lead
- User messages and Orbit replies
- Tool outcomes that record a decision, fact, or unfinished commitment
- Checklist items and goals that are still open or were completed with a lasting result

Skip greetings, acknowledgements, and tool noise that does not change what an Orbit should remember.

### How it is summarized

Use both, in this order:

1. **Deterministic extraction** for facts that do not need a model: objective text, project name, member names, explicit user decisions (“we will ship Friday”), and checklist items with their final state. These become short memory lines with a stable source id.
2. **Model summary** for the rest of the transcript, using the same local-or-connected model path as other Orbit work. The prompt asks for decisions, facts, open questions, and constraints, attributed to the team title and date. If no model is available, keep the deterministic extract and mark the conversation `needs_summary` so it can finish later.

Each participating Orbit gets **its own private memories** (`scope: orbit`, audience = that Orbit only). Do not write system-wide memories from a private team chat. If the team had a project, also attach `projectIds` so the memory follows project access.

A memory line should be usable in that Orbit’s own chat through the existing `memory_search` path.

### Idempotency

- Record a migration row per team conversation: `team_id`, `content_hash` of the transcript, `status`, `memory_ids`, `archived_at`.
- Memory ids are derived from `team_id + orbit_id + extract_key`, so a retry updates the same memory instead of duplicating it.
- Re-running after a partial failure resumes unfinished Orbits only.
- If the transcript changes before archive (should not, once writes are frozen), recompute the hash and replace the derived memories.

### Archive, no data loss

- After every participant has memories (or the user explicitly skips a failed Orbit), mark the team conversation and its child threads `archived`.
- Keep the original messages, attachments, and metadata. Do not call `delete_team_chat`.
- Hide archived teams from Earlier chats. Offer **Archived team chats** in Settings or Memory so the user can open the original transcript read-only.
- Export remains available from that archive view.

### Remote hosts

- The desktop that owns the team runs the migration. The phone does not summarize.
- If a member Orbit lives on another paired computer, write that Orbit’s memories on **its** host, using the transcript the host already stores for a shared team. If the remote host is offline, keep the team unarchived and retry when it reconnects.
- Do not copy another host’s private Orbit memory onto this computer.
- Relay sharing for teams can stay until every paired client that still shows teams has been upgraded; then stop advertising `DiscoverTeams`.

### How the user reviews it

Before archive, show a review sheet per team:

- The proposed memories, grouped by Orbit
- Source excerpts
- Edit, drop, or approve

Nothing is archived until the user approves, or until a later setting “Approve remaining team imports” is turned on. After archive, Memory lists the new notes with a “From Launch planning” source, and the archived transcript stays readable.

## Protocol and older clients

- Older phones and desktops still send `DiscoverTeams` and open `ForTeam` chats. Hosts should keep answering for archived teams until those clients are gone, or return an empty team list and a clear “this team was archived” error rather than a protocol failure.
- Do not remove `HostedTeam` / `ForTeam` from the protocol in the first removal release. Mark them deprecated.
- Direct Orbit sharing, chat, approvals, and MCP stay unchanged.
- A new desktop talking to an old phone: the phone may still show Teams. That is acceptable until the phone updates.

## Project indexing

Solar does **not** keep a code or file vector index for projects.

- File access is live tools in `crates/solar-tools/src/files.rs`: `files_list`, `files_read`, `files_write`, and `files_search`. Search walks the directory and returns bounded line matches (depth 20, 2,000 files scanned, 200 matches). There is no embedding step and no project vector store.
- `project_list` / project folders decide which paths an Orbit may use. `project_observation.rs` watches folders only to attribute diffs after a tool run.
- The only embedding index is **memory** search, and it is Solar’s own code, not Rig:
  - Local `all-MiniLM-L6-v2` embedder in `crates/solar-providers/src/memory_embedding.rs` (Candle, not `rig-core`)
  - Background indexer in `src-tauri/src/memory_index.rs`
  - SQLite FTS5 keyword table plus `sqlite-vec` cosine ranking in `store.rs` and `store_memory_vectors.rs`
- Rig (`rig-core`, `rig-agent`, `rig-memory` 0.47.2) is used for model providers and conversation compaction. `rig-memory` supplies a summarization prompt in `compaction.rs`. It is not the project index, and this branch does not bump Rig.

Group chats do not own a separate project index. A team may attach a `projectId`, and members use the same file tools and project memories as a direct chat. Removing group chats does not require a new indexer. The memory migration above **does** add rows to the existing memory index, so those notes become searchable in each Orbit’s chat.

## Risks

- A model summary can drop a decision or invent one. The review sheet and the kept original transcript are the backstop.
- Private facts from a team chat must not become system-wide memories.
- Offline remote members can stall archive. Leave the team visible under Earlier chats until every participant is done.
- Older clients may still expect Teams in the inbox.
- `orbit_delegate` today requires a shared team roster. Collaboration will break if the UI hides teams before delegation is allowed across Orbits.
- Recursive team delete currently wipes child threads. Archive must not reuse that path.
- Users who relied on `@` mentions need the collapsible “Working with …” activity, or collaboration will feel invisible.

## Decisions for Ryan

1. Approve memories automatically, or always show the review sheet first? Recommendation: review sheet first.
2. Keep archived transcripts forever, or offer a later delete after export?
3. After removal, may any enabled Orbit be asked for help, or only Orbits that share a project with the current one?
4. How long should hosts keep answering `DiscoverTeams` for older phones?
