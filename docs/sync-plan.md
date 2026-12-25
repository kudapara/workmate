# Workmate Sync: architecture plan

Status: proposal for review. Nothing in this document is implemented yet. Of the local
foundations it builds on, only the spaces foundation and the work log are on `main`; the usage
ledger, durable jobs, leases and the Spaces tab are on the `spaces-screen-lease` branch and have
to land on `main` first (see M0).

## 1. What we are building

A Workmate server running on a VPS, and any number of clients connected to it: desktops, later
phones, later teammates. The clients and the server coordinate and get the work done together.

Two decisions shape everything below.

1. **Clients are fully usable offline for hours or days, and sync when they reach the VPS.** A
   client holds a full copy of what it may read, writes locally first, and never waits for the
   network to save a note or run its own agent.
2. **The VPS is always on, and is the authority for coordination.** It is where a job is
   claimed, a shared budget is checked and an approval is settled. It is also a place work can
   run: a headless Workmate with no screen and no microphone, so work continues when every
   desktop is closed.

What that gives the user:

- Everything the user sees converges: journal entries, todos, stickies, focus sessions, spaces,
  the work log, conversations, background jobs, budgets and approvals.
- Changes appear on other connected clients within a second; a client that was offline catches
  up when it reconnects, and nothing it wrote meanwhile is lost or duplicated.
- A job started on the desktop can be watched and approved from another client, or handed to the
  VPS to finish overnight.
- Collaboration is additive: a personal account is a team of one. Shared spaces have members,
  roles and an audit trail.

### Non-goals for the first version

- Real-time collaborative editing of the text inside one note. Two offline edits to the same
  note body keep both versions (see §3.4); characters are not merged.
- Syncing secrets between clients. Keys stay where they are used (see §8).
- A hosted multi-tenant service. The first server is one VPS for one person or one team.

## 2. Two kinds of state

This is the central idea of the plan. Mixing the two is what makes sync designs fail.

**Convergent state** is anything where two clients may both write while apart, and it is enough
that they end up agreeing. Notes, todos, entries, usage rows, the turns of a conversation. This
state is replicated with CRDTs (§3): every client holds it, writes it offline, and merging is
automatic and order-independent.

**Coordinated state** is anything where agreeing afterwards is not enough, because only one
party may act. Claiming a job, spending against a shared budget, answering an approval, holding
a lease. A CRDT cannot provide this: two offline clients that both claim a job will both run
it, and the merge will only record that it ran twice. This state is decided by the server (§5),
and a client that cannot reach the server cannot take part in it.

The consequence for offline use, stated plainly:

| Offline, a client can | Offline, a client cannot |
|---|---|
| Read everything it had synced | See what others wrote since |
| Write notes, todos, stickies, focus sessions | Claim a job offered to "any device" |
| Talk to its own agent and run its own jobs | Spend beyond its offline allowance of a shared budget (§9) |
| Answer approvals for work running on itself | Answer approvals for work running elsewhere |

## 3. Convergent state: what syncs and how it merges

### 3.1 What syncs

| Data | Syncs | Shape | Notes |
|---|---|---|---|
| Journal entries (note, todo, sticky, focus, ask, reply, action, work) | Yes | Add-once record with a few editable fields | Todo ticks, moves between spaces and work-log headlines are edits |
| Spaces: brief, persona, overrides | Yes | Record of independently editable fields | Small, rarely written |
| Usage ledger (tokens, cost) | Yes | Add-only | Sums across clients |
| Delegations and background jobs: goal, report, receipt | Yes | Add-once record; status is coordinated (§5) | |
| Conversations | Yes | Lines by id, each with a place; a changed line replaces the old one | In the store since M0. The agent behind a conversation stays on its home device (§6.1) |
| Read markers (work log last seen, per person) | Yes | Largest value wins | So "since you last looked" is the same on every client |
| Settings | Split | Field record | Preferences sync; machine-local values (pet position, panel size, open spaces, paths) do not |
| Meeting transcripts and other files | Yes | Blob by content hash | No audio: Workmate never saves any |
| The `requests` queue | **Never** | | It is how the agent's MCP process talks to the app on one machine |
| Leases | **Never** | | A screen lease belongs to one machine |
| API keys, Pi auth, local paths, caches, full-text index | **Never** | | Rebuilt or held locally |

Rules of thumb:

- Machine-local state lives in its own table or file, never in a synced row.
- Secrets are referenced by name (`key_ref`) and resolved where the work runs.

### 3.2 Merge rules, by shape

Use an established CRDT library rather than hand-written clocks and resolvers: the difficult
cases (concurrent delete and edit, duplicated and reordered delivery, long-offline peers) are
where hand-rolled sync breaks, and they are what these libraries are tested on.

**The library is Loro.** Automerge 0.13, Loro 1.21 and Yrs 0.28 were each run on this shape in
December 2026: journal rows as a map of maps, conversations as lists.

| | Automerge | Loro | Yrs |
|---|---|---|---|
| Random merge test, 300 runs of 3 devices | all pass | all pass | all pass |
| Build 10,000 rows, 2,000 edits, 500 deletes | 1,028 ms | 69 ms | 39 ms |
| That journal on disk (3.06 MB of text) | 0.54 MB | 3.38 MB, 2.83 MB trimmed | 3.71 MB |
| Load it | 135 ms | 7 ms | 32 ms |
| One edit on the wire | 107 bytes | 92 bytes | 9,120 bytes |
| Merge two devices, 2,000 offline changes each | 116 ms | 28 ms | 28 ms |
| Build a 20,000-line conversation | 2,068 ms | 54 ms | 30 ms |
| Crates pulled in | 46 | 104 | 34 |
| Clean release build, 8 cores | 21 s | 37 s | 8 s |

All three merge correctly, so the choice rests on the rest:

- Loro sends exactly what the other side lacks, given its version, which is the request both
  transports make on reconnect. It keeps whole numbers whole, keeps history (who changed what,
  for audit) and can drop history before a point (§3.3). It costs the most crates and the
  longest build.
- Yrs is the lightest and as fast, but the plain "what changed since" call resends the full
  list of deletions every time (the 9 KB above, growing with every delete), numbers come back
  as floats, and it keeps no history.
- Automerge is 15 to 40 times slower to write here and cannot drop history. Its small files
  are partly the test's doing: the test text is built from sixteen words and compresses far
  better than real notes will.
- cr-sqlite was not run. Its last release is from January 2024, and it would have to ship as a
  loadable SQLite extension inside a signed Mac app. It is ruled out on upkeep, not on a test.

One rule found by the test: a conversation's lines must hang off a top-level container named
after the conversation, not a child of one shared map. Two devices that each start the same
conversation offline would otherwise each create a child under the same key, and one device's
lines would be lost on merge.

Conversation lines are not append-only, as first assumed: the session puts the sentence summing
up a turn in front of the reply, and rewrites it when the summary arrives. So a line has an id
and a place, in the store and in the merged copy alike, and a changed line replaces the old one.

The semantics are:

- **Add-only data** (entries, usage rows, conversation lines, job progress): a set keyed by id.
  Adding the same id twice is a no-op. Ids stay client-generated and time-sortable, as today.
- **Editable fields** (a todo's done flag, an entry's space, a space's colour or brief): each
  field is its own last-writer-wins register, so ticking a todo on one client and moving it on
  another keeps both. `meta` is a JSON blob today; the fields in it that can be edited apart
  (a work entry's thread headline, for one) become fields of their own.
- **Deletes** are tombstones that win over concurrent edits. A deleted row stays deleted.
- **Ordering** comes from the library's logical clocks. Wall-clock time is for display only.
- Every change carries the device and person that made it, for audit.

### 3.3 Long-offline clients and compaction

Tombstones and old history are compacted after 90 days. A client that returns after longer than
that cannot merge its history with the server's, so it does this instead:

1. Sets its unsent changes aside.
2. Takes a fresh snapshot from the server.
3. Replays the unsent changes onto it: new rows are kept; edits to rows that no longer exist are
   dropped and listed for the user ("3 edits were to entries deleted while you were away").

Replaying blindly would bring deleted rows back, so step 3 is a rule, not an optimisation.

### 3.4 The one real conflict

Two clients edit the body of the same note while apart. The later edit becomes the body; the
other is kept as a note beside it in the same space ("Earlier version from <device> at <time>"),
and the note carries a small badge. Nothing is lost silently.

## 4. Replication

### 4.1 Streams

Changes travel in **streams**, and a stream is the unit of access control and of catching up:

- one stream per space, holding everything in that space;
- one stream per person, for what belongs to no space (preferences, read markers, devices).

The cursor a client keeps is per stream. This is deliberately not one log per account: a shared
space is read by several accounts, and each must be able to catch up on it independently.

### 4.2 Transport

The protocol is a sequence of messages over any two-way byte stream, and says nothing about how
that stream is made. Two transports carry it from the first server release, because some
devices can be given SSH access to the VPS and some cannot:

| | SSH | WebSocket over TLS |
|---|---|---|
| For | The owner's own machines | Devices that must not have SSH access: teammates, phones, a borrowed laptop |
| How | The client runs `ssh <vps> workmate sync`; that command joins the running server through a local socket | The client connects to `wss://<vps>/sync` |
| Who it is | The SSH key, which is the device's identity | A device credential issued by an invitation (§8) |
| Server needs | Nothing new: port 22 | A public port, a domain and a certificate |
| Revoked by | Removing the key | Revoking the credential |

Both end in the same place: an authenticated device speaking the same messages to the same
server, with the same access checks. A device is not trusted more for arriving by SSH; what it
may read and do comes from who it belongs to (§7), never from the transport. Keeping the two
identical above the byte stream is a rule: no feature may exist on one and not the other.

A server with only the owner's machines can leave the WebSocket port closed altogether.

- On connect, the client sends its cursor for each stream it follows and receives what it is
  missing; then both sides push changes as they happen.
- Client to server: batches of local changes, safe to resend.
- If the gap is older than the compaction window, the server sends a snapshot (§3.3).
- Neither transport resumes a dropped connection. The client sends keepalives, reconnects with
  backoff and catches up from its cursors.
- Presence (who is connected, which agent is busy on what) is sent live and never stored.
- Files are uploaded separately and referenced by hash.
- Progress from a running job is coalesced to about one update a second.

### 4.3 Client engine

One Rust crate, `workmate-sync`, used by the desktop, by the server's own headless Workmate and
later by a mobile core.

- The local store stays SQLite. Every local write also records the change to send, in the same
  transaction, so a crash cannot lose one or send one that was not saved.
- A sender pushes unsent changes with backoff; a receiver applies incoming ones in a transaction
  and moves the cursor.
- Sync runs off the UI thread; open views are told what changed and redraw.

## 5. Coordinated state: what the server decides

These go through the server as requests with a yes or no answer. None of them is a CRDT.

### 5.1 Claims

- A job or delegated task is either pinned to a device (`run_on`) or offered to any device that
  can do it.
- To run an offered job, a device asks the server for a **claim**. The server grants it to one
  device only, with an expiry. The device renews it while it works; if it stops renewing
  (crashed, went offline), the claim lapses and the job is offered again.
- A device may always run jobs pinned to itself without asking, which is what keeps personal
  work fully offline.
- A job must be safe to restart after a lapsed claim: it resumes from its last checkpoint, and
  its report says it was restarted.

This is the mechanism for "the clients coordinate and get the work done". It is in M2, not last.

### 5.2 Approvals

- An approval belongs to the device running the work, and that device enforces it.
- If nobody answers there, it is offered to the person's other connected clients.
- The server accepts the first answer and tells everyone else it is settled.
- A remote answer can only **allow once** or **deny**. Anything that widens what runs unasked
  (always allow, auto-approve for the session) can only be granted on the device that runs the
  work. A stolen phone session must not be able to turn off the gate on the VPS.

### 5.3 Leases

Leases stay per machine: `screen@<device>`. The server takes no part.

## 6. Devices and the VPS as a place to work

- Each install is a **device**: id, name, platform, capabilities (screen, microphone, shell,
  agent), last seen. Devices are listed in settings and can be revoked.
- **The VPS is a device too**: a headless Workmate with shell and agent, no screen and no
  microphone. The core crate has no UI dependency and the app already runs headless for its
  tests and screenshots, so this is a mode of the existing program (`workmate serve`), not a
  second codebase.
- Work that needs a screen or a microphone (computer use, voice, meetings) can only run on a
  device that has one. The UI says where each job is running.
- **Keys on the VPS.** Running agents there means it needs model keys. They are entered on the
  VPS itself (or sent once, to it alone, over the authenticated connection), kept in its own
  credential store, and never placed in a stream. Other clients see the key's name, not its value.
- The agent on the VPS works in folders on the VPS. Work on files that exist only on a laptop
  stays on the laptop.
- **Mobile**, later: read and write the journal, talk to an agent running elsewhere, watch jobs,
  answer approvals. Push notifications carry ids only; content is fetched over the connection.

### 6.1 Continuing a conversation on another device

A conversation started on the VPS can be continued from a desktop, and the other way round.
The agent does not move: the other device is a window onto it.

- **Every conversation has a home device**: the one whose agent runs it. The agent's working
  memory (Pi's session file) and the folders it works in stay there. The conversation's synced
  record names its home device in place of today's path to the session file, which means
  nothing on another machine.
- **Every device sees the whole conversation**, since its lines sync like the rest of the
  journal (§3.1), with live progress while a turn runs.
- **Typing into it from another device sends the message to the home device**, through the
  server. The home device's agent answers with everything it knew before, and the reply comes
  back as new lines. Stopping a turn and answering an approval travel the same way.
- **This needs a connection to the home device.** Without one the conversation can be read but
  not continued, and the input says so and says why: this device is offline, or the home device
  is. A desktop that is asleep is offline; the VPS is the home that is always there, which is
  the reason to start long work on it.
- A message is delivered once. It carries an id, and the home device ignores an id it has
  already taken, so a retry after a dropped connection does not ask twice.
- The approval gate still runs on the home device (§5.2): a turn driven from elsewhere is
  gated exactly as one typed there.

Not planned: moving a conversation's agent to another device. A fresh agent given the
transcript would know what was said but not what its tools returned, and would be working on a
different machine's files. If that is wanted later it is a separate, explicit action.

## 7. Teams

- `Person` has a `Membership` (role) in a `Team`; a team has spaces.
- Roles per space: `owner`, `admin`, `editor`, `viewer`, plus whether a member's agents may start
  jobs and whether the member may approve.
- A shared space is one stream (§4.1). Sharing a space gives its members that stream.
- Every change records the person, and whether an agent of theirs made it.
- Teammates in a shared space see the same journal, jobs and agent activity live.
- Two agents do not do the same job, because of claims (§5.1), not because of a warning.
- The server checks membership on every request and every subscription, in one place
  (`can_read`, `can_write`), used for snapshots and live changes alike.
- Keys stay personal at first; a team-held key is a later feature.

## 8. Security and privacy

- Every connection is encrypted: by SSH, or by TLS for WebSocket.
- **Each device has its own identity, revocable alone**; revoking it closes its connection.
  - Over SSH it is the device's key. The server's entry for that key is pinned to the sync
    command (`command="workmate sync --device <id>"`, no shell, no forwarding), so the key can
    do nothing on the VPS but sync as that device. `workmate device add` writes the entry.
  - Over WebSocket it is a credential issued by an **invitation**: the owner (or a team admin)
    creates a one-time code naming the person and what they may join; the new device presents it
    once and receives its own long-lived credential, kept in its credential store. No passwords.
    Sign-in with passkeys or a provider can replace invitations later without changing anything
    else.
- An invited device never gains SSH access, and nothing it can send reaches a shell on the VPS
  except through a job that passes the approval gate there (§5.2).
- The server's disk holds everything in plain form in the first version, so it must be a machine
  the owner trusts. That is the point of self-hosting on a VPS.
- End-to-end encryption per space is a later option. It conflicts with the server running
  agents on that space's data, so it would be for spaces the server only stores.
- The approval gate runs on the device that executes, including the VPS. With no person at the
  VPS, everything that would ask is forwarded (§5.2), and a job waits rather than proceeding.

## 9. Budgets across devices

- Usage rows are add-only and sync like any other (§3).
- A cap is coordinated state. The server holds the authoritative total.
- Online, a device asks before a model call would cross a cap.
- **Offline allowance.** While connected, each device is granted a slice of what is left under
  each cap that it may spend without asking. Offline, it spends only from that slice and stops
  when it is used up. Overspend while apart is therefore bounded by the slices handed out, which
  the server never lets exceed what is left.
- Day and month boundaries for a shared cap use the team's time zone, not each device's clock.

## 10. Server and delivery

### 10.1 The server

One program on one VPS:

- the sync service and the coordination requests of §5, reached over SSH (a local socket) and
  over WebSocket (a public port, optional);
- a headless Workmate that can run jobs (§6);
- SQLite for storage, files on disk.

Postgres, an object store, Redis and a load balancer are not needed for one person or one team
and are left out. If a hosted service for many teams is ever wanted, the storage layer is the
part to swap; the protocol does not change.

Every message carries a schema version; clients ignore fields and kinds they do not know.

### 10.2 Phases

**Where this stands (25 December 2026).** M0 is built. From M1 and M2, the part needed to
continue a server's conversation from another device is built, on branch `m1-link`: `workmate
serve`, the client engine, both transports with invitations, journal sync for one person, and
§6.1 (messages to the home device, taken once; live reply and approvals shown on the others).

Built more simply than this plan says, and still to do:

- One stream for everything, not one per space and per person (§4.1). Enough for one person;
  teams (M4) need the split.
- Not shared yet: a space's settings overrides, usage and budgets, jobs and delegations, read
  markers, files, synced settings.
- No compaction or recovery for a device away past the window (§3.3).
- No claims: a job cannot be offered to the server yet, and the server runs one conversation at
  a time.
- The SSH key is not pinned to a device id by the server; the README shows how to restrict a
  key to `workmate sync` by hand.
- Revoking a WebSocket token does not drop a device that is connected at that moment.

Each phase ends with a test that can be run, and is not done until it passes.

- **M0: Ground work, local only.**
  Land the budget, jobs, lease and Spaces tab work on `main`. Move conversations into the store
  as add-only lines. Split machine-local settings from synced ones. Evaluate the CRDT candidates
  on the real schema and pick one.
  *Done when:* two copies of a journal, edited apart by a randomised test (adds, edits, deletes,
  in any order, with duplicated delivery), always merge to the same state, and a deleted row
  never returns.
- **M1: One person, the VPS and two desktops.**
  `workmate serve`, streams, the client engine, and both transports: SSH with pinned keys, and
  WebSocket with invitations. Both are built here, against one protocol test suite, so that
  neither becomes the one that works.
  *Done when:* one desktop is connected by SSH and the other by WebSocket, and a note written
  on one appears on the other within a second; a desktop used offline for a day (notes, todos,
  its own agent) merges cleanly on reconnect; a client back after the compaction window
  recovers by §3.3.
- **M2: Work on the VPS, and coordination.**
  Claims, approval forwarding, jobs running on the VPS, live job progress, presence, and
  continuing a conversation from a device other than its home (§6.1).
  *Done when:* a job started on a desktop is handed to the VPS, the desktop is closed, the
  second desktop watches it and answers its approval, and it finishes; when two devices ask
  for the same offered job, exactly one runs it, including when the winner is then killed; and
  a conversation started on the VPS is continued from a desktop, the agent's answer showing it
  remembers the earlier turns, with a message resent after a dropped connection asked once.
- **M3: Budgets across devices.**
  Authoritative totals and offline allowances.
  *Done when:* two devices spending against one cap, one of them offline, never exceed it.
- **M4: Teams and shared spaces.**
  People, memberships, roles, shared streams, attribution, audit export. Teammates join by
  invitation over WebSocket; none of them needs SSH access.
- **M5: Mobile.**
  The shared core behind thin iOS and Android apps, with push.
- **M6: Operations and privacy.**
  Backup and restore, compaction, monitoring, optional end-to-end encrypted spaces.

## 11. Failure modes and invariants

- **Duplicate or reordered delivery:** harmless; merging is idempotent and order-independent.
- **Offline longer than compaction:** snapshot and replay by §3.3.
- **Clock skew:** ordering does not use wall clocks.
- **Device lost:** revoke it; only changes it never sent are lost.
- **Server down:** clients keep working offline on convergent state; coordinated actions wait.
- **Device dies holding a claim:** the claim lapses and the job is offered again.
- **Server restored from an old backup:** clients hold newer history than the server; they push
  it back. Claims and budget totals are rebuilt from the synced records.

Invariants, each with a test:

1. Two clients that have seen the same changes are in the same state.
2. No acknowledged write is lost.
3. A deleted row never returns.
4. An offered job is run by at most one device at a time.
5. A cap is never exceeded by more than the allowances outstanding.
6. No secret appears in any stream.

## 12. Decisions

Decided:

- Clients are fully usable offline for hours or days and sync when they reach the VPS.
- The VPS is the authority for coordination and can run work itself.
- Convergent state uses a CRDT library, not hand-written merge rules. The library is Loro (§3.2).
- The first server is a single self-hosted program with SQLite.
- Two transports from the first server release, one protocol: SSH for machines that can be given
  access to the VPS, WebSocket over TLS with invitations for those that cannot.
- A conversation's agent stays on the device that started it. Other devices continue the
  conversation by sending to that device; the agent is not moved (§6.1).

Open:

1. May the VPS agent run with auto-approve for jobs the owner marks as trusted, or does every
   gated action always wait for a person?
2. How large an offline allowance a device gets by default, as a share of what is left.
3. Team keys: personal only at first, or a team-held key from M4?
4. Mobile: native shells around the Rust core, or a cross-platform UI layer?
