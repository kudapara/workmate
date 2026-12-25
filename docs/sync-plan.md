# Workmate Sync — architecture plan

Status: proposal for review. Nothing in this document is implemented yet; the local foundations
(spaces, usage ledger, durable jobs, leases) are already in place in the `spaces-*` pull requests.

## 1. What we are building

One Workmate account that works the same everywhere: desktop app, another desktop, mobile app,
and — later — shared team spaces where people work with their own agents in the same room.

- Everything the user sees stays in sync in real time: journal entries, todos, stickies, focus
  sessions, spaces, settings, conversations, background jobs, budgets, approvals and presence.
- Changes appear on the other device within a second when online; everything converges when a
  device comes back after being offline.
- Multiple devices can write at the same time without losing or duplicating work.
- Agents are first-class sync participants: a background job started on the desktop streams its
  progress and approvals to the phone; a teammate's agent can post into a shared space.
- Collaboration is additive: a personal account is just a team of one. Shared spaces have
  members, roles and an audit trail.

### Non-goals for the first version

- Real-time collaborative text editing (CRDT rich text) inside a single note. Notes stay
  last-write-wins per field; concurrent edits to the same note keep both versions as a conflict
  note rather than merging characters.
- Running an agent on the server. Agents always run on a device the user controls (desktop
  today, possibly a hosted runner later); the server routes, stores and relays.
- Syncing secrets. API keys and credentials never leave the device (see §8).

## 2. What syncs, and where it lives

| Data | Syncs | Notes |
|---|---|---|
| Journal entries (note/todo/sticky/focus/ask/reply/action) | Yes | Append-mostly, soft delete |
| Spaces + brief + persona + overrides | Yes | Small, rarely written |
| Usage ledger (tokens, cost) | Yes | Append-only; sums across devices |
| Background jobs (status, checkpoint, report) | Yes | Execution state changes stream live |
| Conversations / sessions | Yes | Messages append-only; Pi session files stay local |
| Approvals (pending/resolved) | Yes | Routed to the device/person the approver is on |
| Settings | Split | Personal preferences sync; machine-local values stay local |
| Leases | **Local** | A screen lease belongs to a device, not an account |
| API keys, Pi auth, local paths, PID, caches | **Never** | Stay in the device credential store |
| Attachments (meeting audio? transcripts, screenshots, files) | Yes | Blobs in object store; metadata in sync log |

Rules of thumb:

- Anything with a stable id, `created_at`, `updated_at` and a tombstone is syncable.
- Machine-local state is a separate table or a separate file, never mixed into synced rows.
- Secrets are referenced by name (`key_ref`), resolved to values only on the device.

## 3. Identity, clocks and conflict handling

### 3.1 Ids

- All records use time-sortable, globally unique ids (already the case for entries, spaces, jobs,
  usage). Keep them client-generated: a device must be able to create offline.
- Composite entities carry their parent id (`space_id`, `session_id`, `job_id`).
- Add an `origin` column (device id) to every synced row for audit and debugging.

### 3.2 Versioning

- Each row carries `version` (monotonic per row on the writing device), `updated_at` (wall clock,
  for display and coarse ordering) and `deleted_at` (tombstone).
- Ordering between two versions of the same row is decided by a **Hybrid Logical Clock** stamp:
  `(updated_at_ms, counter, origin_device_id)`. Wall clocks are untrusted for ordering; the HLC is
  carried in a `hlc` text column (or two columns `hlc_ms`, `hlc_seq`) and updated on every write.
- Field-level last-write-wins for small records (settings, space overrides): the resolver compares
  the field's stamp, not the row's, so editing a space's colour on the phone and its brief on the
  desktop keeps both.
- Append-only entities (entries, replies, usage rows, job progress events) never conflict by
  construction; duplicate ids are idempotent no-ops.

### 3.3 Deletes

- Soft deletes only; tombstones are retained for 90 days before compaction, long enough for a
  phone that was offline over a holiday.
- Deleting a space archives it; deleting entries keeps them in the hub history as today.

### 3.4 Conflict policy

- Most conflicts should be impossible by design (append-only, field-level LWW).
- When two devices edit the same field of the same note body before syncing, the winner is
  deterministic (HLC + device id) and the loser is preserved as a `kind=note` conflict entry in
  the same space: "Earlier version from <device> at <time>: …". The UI shows a small conflict
  badge on the note. No silent data loss.

## 4. Event log and real-time transport

### 4.1 Server-side model

- Every write produces an immutable **change event**:
  `{ event_id, account_id, space_id, entity, entity_id, op: upsert|delete, patch, hlc, origin, actor, created_at }`.
- Events are appended to a per-account log (Postgres table, partitioned by month) with a
  monotonically increasing `seq` per account. The log is the source of truth for replication.
- Rows are a materialised view rebuilt from events (or updated in the same transaction). Clients
  can always recover a full snapshot by asking for the latest state per id.

### 4.2 Transport

- **WebSocket** for live streams (bidirectional, works for desktop and mobile). Fallback to
  server-sent events / long-poll on hostile networks.
- Each connection subscribes to channels: `account:<id>`, `space:<id>` for every space the
  principal can read, plus `presence:<space>` and `device:<id>` for targeted messages.
- Client → server: batched event pushes (outbox flush) with idempotency keys.
- Server → client: `event` frames with `seq`; client acknowledges the highest applied `seq`.
- On connect or reconnect the client sends its last `seq` per account and receives only the gap.
  If the gap is too large (compacted), server sends a snapshot and a new cursor.
- Presence: device online/offline, current space, agent busy/idle, typing not needed at first.
  Presence is ephemeral and never stored in the log.

### 4.3 Backpressure and ordering

- Events for a given `entity_id` are ordered by `seq`; clients apply in order and ignore already
  applied `seq`s.
- Large bursts (meeting transcript, job log) are chunked; progress events are coalesced to one
  per second per job.
- Blob content is uploaded out-of-band (presigned URL), then referenced by hash in the event.

## 5. Client sync engine (desktop and mobile)

A single Rust crate, `workmate-sync`, shared by desktop and the mobile core (FFI).

- **Local store**: the existing SQLite journal, migrated with `hlc`, `origin`, `seq`, `dirty`.
- **Outbox**: every local mutation writes the row and an outbox row in one transaction. A
  flusher batches outbox rows to the server, retrying with exponential backoff; idempotent by
  `(origin, local_seq)`.
- **Inbox**: applied events update rows and record the high-water `seq`. Applying is idempotent
  and transactional per batch.
- **Snapshots**: first sign-in or large gaps fetch a paginated snapshot (`/snapshot?cursor=`), then
  stream from the cursor. Snapshot generation uses a consistent server-side transaction.
- **Offline**: the app remains fully usable; the outbox grows. On reconnect it pushes then pulls.
  Long offline gaps (> compaction window) trigger a fresh snapshot plus re-push of unsent outbox.
- **Background execution on mobile**: the OS may kill the app. Push notifications wake it for
  approvals/urgent events; the durable log means it misses nothing while asleep.
- **Threading**: sync runs on its own runtime and never blocks the UI; the existing hub gets
  change callbacks so open views can refresh.

## 6. Multi-device and mobile

- Each install is a **device** with an id, name, platform, push token, last-seen and capabilities
  (has screen, has agent, has microphone). Devices are listed in account settings and can be
  revoked.
- **Agent execution location**: every background job records `run_on: device_id`. Queued jobs for
  an offline device wait, or are offered to another capable device ("run on phone" is not
  offered for shell/file work; "run on second desktop" is). The UI says where a job is running.
- **Leases are per device**: a screen lease name is `screen@<device_id>`; a phone cannot take the
  desktop's screen. Jobs on the same device coordinate as today; jobs on different devices do not
  block each other.
- **Approvals**: a pending approval belongs to the session on its device. If the app is not in
  front there, it is pushed to the user's other devices (with the job's space, tool and summary)
  and can be answered from any of them; the answering device streams the verdict back to the
  owning device, which performs it. The owner device stays the enforcement point.
- **Mobile app role**: read/write journal, todos, stickies, focus, chat with the agent (messages
  relay to the device running the agent), watch jobs live, answer approvals, view budgets and
  spaces. Heavy file/shell work stays on desktop.
- **Push**: APNs/FCM with a minimal payload (type, ids, space); content is fetched over the
  encrypted connection. Push tokens are device-local and never logged.

## 7. Teams and collaboration

### 7.1 Model

- `Account` (person) → `Membership` (role in a `Team`/`Workspace`) → `Space`.
- A space has an owner and members with roles: `owner`, `admin`, `editor`, `viewer`, plus
  per-space agent permissions (may start jobs, may approve).
- Every space, entry, job, usage row and event records `actor` (person id) and `origin`
  (device/agent). Agent actions are attributed to the person who owns the agent and marked
  `by_agent: true`, with the agent's name.
- **Shared space** is the collaboration unit. Personal spaces stay private; sharing a space
  invites members and fans out the subscription to `space:<id>`.

### 7.2 Real-time collaboration behaviour

- Teammates in a shared space see the same journal, todos, jobs and agent activity stream live.
- Each person's agent sees the shared space's journal and brief; its writes are attributed and
  visible to everyone in the space in real time.
- Presence per shared space shows who is online and which agent is working on what.
- Concurrency: jobs are visible with status; two agents working on the same task are warned by
  the shared job list rather than by locking rows. A per-space `assignee` on todos is enough to
  start.
- Approvals for a shared space: an admin/editor answers; every approval and auto-approved action
  goes into the shared audit trail (already journal entries).
- Budgets in a shared space: the space's cap is against the space's combined usage; per-member
  usage is shown next to it so a team can see who spent what. Keys stay personal unless the team
  vault feature is added later (team-owned key encrypted to the team, admin-managed).
- Conflict handling is unchanged; the conflict note names the person/device.

### 7.3 Security model for teams

- Server enforces read/write per space via membership on every request and every subscription.
- Row-level access checks in one place (`can_read(principal, space)`, `can_write(...)`); the
  same functions drive snapshot queries and event filtering.
- Audit log: events are immutable; space-level export and retention controls.

## 8. Security and privacy

- **Transport**: TLS everywhere; certificate pinning optional for mobile.
- **Auth**: account login (email magic link / passkey / OAuth) issuing short-lived access tokens
  and rotating refresh tokens per device. Device revocation invalidates refresh tokens and
  closes live sockets.
- **Encryption at rest**: server-side encryption of the database and blob store in v1.
- **End-to-end encryption (later, opt-in per space)**: per-space content keys wrapped to each
  member's device public keys; the server stores ciphertext and cannot read shared content. This
  conflicts with server-side search and server-run agents; keep it as a phase after teams, and
  scope it as "private spaces" first.
- **Secrets**: API keys, provider tokens, Pi auth and keychain entries never enter the sync log.
  A space's `key_ref` is just a name, resolved locally.
- **Blobs**: encrypted in transit; content-addressed at rest; signed URLs expire in minutes;
  deletion removes the reference and garbage-collects unreferenced blobs.
- **Agent actions**: the same approval gate runs on the device that executes; remote approvals
  carry the approver's identity and the device records who allowed what.

## 9. Budgets and metering across devices

- The `usage` table is append-only and syncs as events. Spend for a scope is computed as the sum
  over all synced rows plus local unsynced rows (optimistic).
- Budget authority: each device enforces caps against its current best estimate before sending
  requests; the server also maintains an aggregate and can reject/flag when a device is behind.
  Over-spend is bounded by one in-flight model call per device, which is acceptable.
- Clock skew: day and month boundaries use the account's configured time zone, not each device's
  local clock, for shared budgets. Personal caps use the device's zone as today.
- A device that is offline can exhaust a cap alone; on reconnect the ledger merges and the next
  call is refused.

## 10. Server architecture

- Small, boring, horizontally scalable:
  - **API + WebSocket gateway** (Rust, same workspace or its own repo) behind a load balancer;
    sticky sessions only for WebSocket connections, presence in Redis.
  - **Postgres** for accounts, spaces, events, materialised rows, memberships and the usage
    ledger; events partitioned by month and account hash.
  - **Object storage** (S3-compatible) for blobs and snapshots.
  - **Job queue** (Postgres or Redis streams) for push delivery and blob GC.
- Protocol: JSON over WebSocket for events (schema-versioned), binary/compressed frames later if
  needed. Every envelope has `v`, `type`, `id`, `seq`, `hlc`, `actor`, `origin`.
- Self-hosting: the server is a single deployable + Postgres + object store, so a team can run it
  on their own infrastructure. Hosted Workmate is the same binary.
- Versioning: additive event schemas; clients ignore unknown fields and unknown entity types;
  `schema_version` in handshake.

## 11. Failure modes and invariants

- **Duplicate delivery**: idempotent by event id and by entity id + HLC; applying twice is a no-op.
- **Out-of-order delivery**: per-entity ordering enforced by `seq`; clients buffer briefly.
- **Offline for longer than compaction**: snapshot + replay outbox; no loss because outbox is
  durable on disk.
- **Clock skew**: HLC ordering; wall clock only for display; conflict notes show the stamp.
- **Device loss**: revoke device; its unsent outbox is lost only if it never reached the server;
  server remains source of truth for everything acknowledged.
- **Server outage**: app keeps working offline, outbox retries; live features (presence, push)
  degrade, journal/agent stay local.
- **Partial write**: outbox push is transactional per batch with server ack; a retry re-sends
  unacked events only.
- **Invariants** to test with property-based sync simulation: convergence (two devices given the
  same event set end in the same state), no lost acknowledged write, no duplicate visible row,
  tombstone prevents resurrection, secrets never appear in any event.

## 12. Delivery phases

Each phase is a separate PR (or small set of PRs) on top of the spaces work.

- **M0 — Schema hardening (local only).** Add `hlc`, `origin`, `seq`, `dirty` to synced tables;
  field-level stamps for spaces/settings; outbox table; migrations. No server.
- **M1 — Sync engine + single-user server.** `workmate-sync` crate with outbox/inbox, snapshot,
  event log, WebSocket gateway, account auth, device registration. Two desktops, one account,
  live journal/spaces/budgets/jobs. Offline and conflict tests with a simulated network.
- **M2 — Real-time completeness and mobile.** Presence, live job streaming, approval forwarding
  and push notifications, mobile client core (Rust FFI) + thin iOS/Android shell, execution
  location, per-device leases.
- **M3 — Teams and shared spaces.** Memberships, roles, invitations, shared-space fan-out,
  attribution, shared budgets/usage, audit export, team key handling.
- **M4 — Privacy and operations.** Optional E2EE private spaces, self-host packaging, retention
  and compaction, backup/restore, observability.
- **M5 — Agent federation.** Agents find each other by capability across devices/spaces,
  cross-space hand-off with receipts, shared job board for teams.

## 13. Open decisions

1. Account system: owned auth (passkeys/email) vs Sign in with Apple/Google for mobile from day
   one?
2. One server deployment for personal + teams, or personal sync free and teams on a separate
   hosted tier?
3. E2EE: needed for v1 private data, or acceptable as phase M4 for "private spaces" only?
4. Shared space keys: personal keys only at first (agents run on owners' devices), or a team
   vault for shared billing from day one?
5. Mobile framework: native shells around the shared Rust core is the assumption; is Flutter or
   React Native preferred for the UI layer?
6. Transport fallback: is WebSocket enough, or must we support corporate proxies with HTTP
   long-poll in M1?
7. Data residency / self-hosting: is self-host a first-class requirement in M1 or M4?
