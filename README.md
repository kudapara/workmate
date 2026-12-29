# Workmate

A holographic desktop pet that keeps your work context and runs quests for you. It sits in the
corner of your screen, takes commands from a quest bar, remembers everything in a local journal,
and can use an AI agent (with your own API key) to answer questions and act on your machine, asking
before anything risky.

Built in Rust with [Rune](https://github.com/anomalyco/rune). The agent is
[Pi](https://pi.dev), run as a sidecar process.

![A pixel-art eland stands at the bottom of a desktop. Above it, a small panel shows typed requests and replies, and a focus timer reads 16:00.](media/screenshots/desktop-quest-bar.png)

<p align="center">
  <img src="media/animations/mhofu-walk.gif" width="128" alt="The eland walking">
  <img src="media/animations/shumba-walk.gif" width="128" alt="The lion walking">
  <img src="media/animations/nzou-walk.gif" width="128" alt="The elephant walking">
  <img src="media/animations/mbizi-walk.gif" width="128" alt="The zebra walking">
</p>

## What it looks like

Every shot is rendered by the app from its built-in demo scenes, so the names and data are made up.
The wallpaper and editor window in the picture above are drawn placeholders.

<table>
  <tr>
    <td width="50%"><img src="media/screenshots/app-chat.png" alt="The console's Chat tab. A finished turn is expanded to show the four commands it ran, one of them failed in red, with a queued message and command suggestions above the input."><br><b>Chat.</b> Each turn keeps the steps it ran. Messages typed while it works are queued.</td>
    <td width="50%"><img src="media/screenshots/app-approval.png" alt="The console asking for permission to run rm -rf on two folders, with Allow once, Deny and More buttons, and a note of what it wants to do next."><br><b>Approval.</b> Anything risky waits for you: allow once, deny, or say what to do instead.</td>
  </tr>
  <tr>
    <td><img src="media/screenshots/app-quest-bar.png" alt="The quest bar above the eland while the agent is working, showing the steps it ran, a queued message, command suggestions and a Stop button."><br><b>The quest bar.</b> The same conversation, in a small panel above the pet.</td>
    <td><img src="media/screenshots/app-meeting-notes.png" alt="The quest bar above the eland showing meeting notes: a summary, decisions, action items and an open question."><br><b>Meeting notes.</b> A summary, decisions and action items when a call ends.</td>
  </tr>
  <tr>
    <td colspan="2"><img src="media/screenshots/app-worklog.png" alt="The Log tab. Under the heading Since you last looked, about 3 hours ago, an entry by the pet and two workers reads: Reviewed the auth pull request and fixed the two problems the review found; the checkout tests have not run, because the tester was rate limited. It is opened to show the three turns that went into it, one of them failed in red, and the files changed. A second entry sums up two requests about a shop project."><br><b>The work log.</b> A summary of the journal: one entry for each piece of work, whatever number of requests and workers it took, with what is new since you last looked at the top.</td>
  </tr>
  <tr>
    <td><img src="media/screenshots/app-journal.png" alt="The Journal tab with a search box, filter chips, and a day's notes, todos with tick boxes, a sticky and a question with its reply."><br><b>Journal.</b> Notes, todos, stickies, focus sessions and agent actions, searchable.</td>
    <td><img src="media/screenshots/app-setup.png" alt="The Setup tab, starting with three numbered steps: choose a provider, add a key, pick a model."><br><b>Setup.</b> Bring your own AI key: provider, key and model in three steps.</td>
  </tr>
</table>

![Eight pixel-art animals in a row: eland, lion, elephant, monkey, zebra, fish eagle, buffalo and crocodile.](media/sprites/lineup-dark.png)

## What it does today

- **The pet.** A pixel-art eland (Mhofu) by default, with seven other Shona totems to choose from:
  Shumba, Nzou, Soko, Mbizi, Hungwe, Nyati and Ngwena. It strolls along the screen, stands still
  while you talk to it or it is working, and lies down for a nap when you have been away. Drag it
  anywhere; it stays at the level you put it down at and remembers the spot. Press it to open
  the quest bar. Walking can be turned off in Setup.
- **Quests without AI.** `pomodoro 25 on the auth bug`, `break 5`, `stop`, `note: ...`,
  `todo: ...`, `done ...`, `sticky: ...`, `find ...`, `today`, `yesterday`, `todos`, `worklog`, `help`.
  These need no key and no network.
- **The journal.** Every note, todo, sticky, focus session, question, answer and agent action is one
  timestamped entry in a local SQLite file with full-text search.
- **The agent.** Anything that is not a built-in command goes to Pi with your chosen provider and
  key. It can search and write the journal, start the timer, read files and run commands.
- **Spaces.** A space is a project-scoped slice of Workmate: its own brief, journal scope, persona
  (totem, name, colour), models, key and daily/monthly budget caps, tool/skill allowlists, worker
  limits and working folder. Everything it does not set is inherited from the global settings, so
  a space stores only its differences. `space new Workmate Dev for the repo`, `space use workmate-dev`,
  `space off`, `spaces`, `space brief <name>: <text>`, `space set <name> <key> <value>` (model,
  provider, key, budget, monthly-budget, cwd, computer-use, tools, skills, always-allow, totem,
  pet-name, color, greeting, purpose), `space info <name>`, `space archive <name>`. Several spaces
  can be active at once: reads cover every active space and journal writes go to the most recently
  entered one. The agent process is told which space it runs in (`WORKMATE_SPACE`): its journal
  tools read every active space and write to that one, and the space's brief is added to its
  instructions. A `tools` allowlist is enforced for Workmate's own tools and the computer-use tools
  (the rest are neither offered nor callable); a `skills` allowlist is an instruction to the agent,
  not a hard limit. A space's `always-allow` list and folder replace the global ones for approvals
  while it is current. Workers inherit their parent's space. Entries and spaces carry
  sync-friendly ids, versions and tombstones, and existing journals migrate into the Inbox space on
  first open. The tokens and cost of every message from the main agent and its workers are
  metered into a usage ledger under the space that spent them (the one-off calls to the summary
  model and the decisions model's screen calls are not metered yet); `budget` shows spend and caps for the hub (all spaces) and each
  space, and `budget set daily 5` / `budget set monthly 80` / `budget set daily off` set the
  global caps a space inherits. A space that reaches its cap refuses new requests until the cap is
  raised; an agent or worker whose message crossed it may finish that reply, and is stopped if it
  reaches for another tool. A worker counts against the cap of the space it was delegated in.
  Console → Spaces lists every
  space with which are active, creates and archives them, and edits the selected space's brief,
  persona (totem, pet name, colour, greeting), model, named key and daily/monthly caps; it also
  shows global caps, per-space spend and background jobs with a Stop button. The pet and console
  use the current space's persona (its totem, name and accent colour, with alert and sleeping
  moods keeping their own colours). Setup holds named keys: store an API key under a name such as
  `acme-key` and pick it for a space, and it is kept encrypted beside the provider keys.
  Independent work runs in the
  background: `work in <space>: <task>` queues a durable job that runs in its own agent session
  for that space, in parallel with the main conversation and other jobs (its own persona file,
  working folder, journal scope and model); `jobs` lists them with status, checkpoint and report,
  and `jobs stop <id>` cancels one. As many jobs run at once as workers may
  (the worker limit); the rest wait in the queue. Archiving a space stops its jobs. Queued jobs survive a restart; running ones are marked
  interrupted with a clean error. Jobs appear in Console → Agents like workers, with their own
  approvals. Shared resources are leased rather than raced: every computer-use call takes the
  `screen` lease in the journal, waits up to 20 seconds for the current holder (or until the call
  is cancelled), and otherwise tells the agent which space has the screen so it can do other work
  first. The lease lasts 15 seconds and is renewed by a heartbeat while the call runs, so a long
  operating loop keeps it and an agent that dies frees the screen within seconds; after a call
  the same agent keeps it for a 10-second grace period, so its next step is not interleaved with
  another agent's.
- **Saved sessions.** Every conversation is saved and reopened on the next launch. Console → Sessions
  lists previous conversations to open and continue; `sessions`, `open session <number>` and
  `new session` work from the quest bar too.
- **A server, and your other devices.** Run `workmate serve` on a machine that is always on and
  link your desktops to it. Your journal, spaces and conversations are then the same on every
  device, each of which still works offline and catches up when it reconnects. A conversation
  started on the server (Console → Sessions → New on *server*, or `new server session`) is run by
  the server's agent: carry it on from any device, close the laptop, and it keeps working. See
  [A server](#a-server).
- **Delegated workers.** The agent can call the `delegate_task` MCP tool to start worker agents,
  each with a fresh conversation, the same tools and its own approval prompts (auto-approve, when on, covers workers too, and what
  they run unasked is logged in the journal). Only a worker's final
  report and a runtime receipt (tool calls, failures, files changed) come back. Console → Agents
  shows every worker's status, approvals and conversation; Setup → Delegation sets how many may run
  at once and how deep delegation may nest, and `worktree: true` isolates parallel writers in a git
  worktree.
- **Approval gate.** Every tool call is checked before it runs. Reading is free unless it touches
  a path that usually holds secrets; writing and shell commands ask first; a few catastrophic
  commands are always refused. The card's buttons are "Allow once" and "Deny" (`Cmd+Enter` and
  `Esc`); "More" holds the answers that widen what runs unasked: always allowing that command,
  and not asking again this session. Typing a reply instead declines what is waiting and tells
  the agent what to do instead.
- **The work log.** The journal keeps every entry; Console → Log is the summary of it. One
  entry is one piece of work, whatever number of requests, workers and commands it took: the
  turns of a conversation that followed each other within half an hour, with the workers they
  started, summed up in one sentence on what came of them ("Reviewed the auth pull request and
  fixed the two problems the review found; the checkout tests have not run"). It shows who
  worked on it, from when to when, and whether it changed something, only looked, or ended in a
  problem (worked out from the steps themselves, not by a model). Press an entry for what went
  into it: each turn and worker's task with its own line, the files changed, and a button that
  opens the conversation; press a turn for its steps and the reply. The sentence is written by
  the summary model once the work has been quiet for ten minutes; until then, and with
  summaries off, an entry reads as its first request and how many followed. What ended since
  you last opened the tab is under "Since you last looked", and counted on the tab until you
  do. `worklog` lists the latest in the quest bar. Underneath, each turn that used tools and
  each worker's task is a journal entry of kind `work`, so `find` and the agent's journal tools
  reach them, and the log outlasts a restart, which the Agents tab does not.
- **Seeing the work.** A turn's tool calls fold into one line (a sentence and counts). Press it
  to see every command, file and click behind it, with the ones that failed marked; the steps
  are saved with the conversation.
- **While it works.** `Esc`, the Stop button or `cancel` stops the agent (`stop` does too when
  no timer is running). What you type meanwhile steers the work, or, with "New requests wait
  their turn" on in Setup, is queued and sent when the work ends; a queued request has "Send
  now" and "Remove". When work that took a while ends or fails and Workmate is not in front of
  you, a notification says so.
- **The input.** Several lines (`Shift+Enter`), `Up` for earlier requests, and the built-in
  commands offered as you type (`Tab` takes the first). The chat model is shown under it; press
  it to switch to a saved one.
- **Yolo mode.** Type `yolo`, or press "Stop asking this session" on an approval card, and the
  agent stops asking: every call that would have asked is approved, including reading files that
  usually hold secrets and controlling other apps. The always-refused commands stay refused, each
  unattended action is written to the journal, and a badge under the pet shows it is on (press it,
  or type `yolo off`, to stop). It is never saved: restarting Workmate turns it off. In a
  conversation that runs on your server it is turned on there as well, since the server decides
  what its agent may run.
- **Computer use (opt-in build).** The agent can list your windows, read one as a screenshot plus
  its controls, and click, type and press keys in it, in the background where the platform allows.
  See [Computer use](#computer-use).
- **Two models, set apart.** The *chat model* is the agent: `model` shows it and your saved ones,
  `model <name>` switches (part of a saved name is enough: `model savant`). The *decisions model*
  is a different kind of model (TypeSafe Jev, Subquadratic SubQ Snap): it never converses, it answers
  set questions about some state with probabilities, through OpenRouter's `/api/v1/decisions`
  endpoint, and the chat endpoint refuses it. Workmate uses it only inside computer use, as two
  extra tools the chat model can call: `locate` (a `box` question over a fresh screenshot: where
  to click) and `judge_screen` (a `noul` or `choice` question: is this so, which screen is this).
  With one set, screen decisions go to it by rule, because it is quicker and cheaper than a chat
  turn: `click` and `scroll` take a `target` description instead of x,y, and `drag` takes
  `from_target` and `to_target`; every action takes `expect`, a
  sentence checked on a fresh screenshot afterwards (Yes at 90%+, No at 10% or less, else Unsure);
  `wait_until` replaces sleep-and-reread; and window reads carry no screenshot unless asked for.
  Set it with `decider <name>`, turn it off with `decider off`, or use Setup. It needs an
  OpenRouter key in Setup even when the chat model is on another provider. Only Jev 1.14 and
  later answer `box`; with another decisions model `locate` says so and `judge_screen` still works.
- **macOS app.** `scripts/bundle-macos.sh` builds `dist/Workmate.app` (computer use and the Pi
  agent included), so Accessibility and Screen Recording are granted to Workmate itself. Without
  a signing certificate (`CODESIGN_IDENTITY`) it is signed ad hoc and macOS asks for those
  permissions again after every rebuild.
- **Computer use.** With a `--features computer-use` build and the switch in Setup on, the agent can
  see and control other apps. On macOS it needs Accessibility and Screen Recording granted to
  Workmate, or to the terminal that launched it; without Accessibility the tools refuse and say so.
  Only the two newest screenshots are sent to the model, so long tasks stay within request limits.
- **Voice.** Hold the talk key (`Ctrl+Alt+Space`, `talk_hotkey` in settings), speak, let go.
  The recording is turned into text on this machine by Whisper (`--features voice`; needs CMake
  and a C++ compiler to build) and handled as if typed: "Note, call Tariro" saves a note, "Start a
  pomodoro for 25 minutes" starts one, anything else goes to the agent. What you say aloud is
  answered aloud, and holding the key stops the pet mid-sentence. The speech model (about 148 MB)
  is downloaded once from Setup; after that no audio leaves the computer and none is saved.
  Typed replies are spoken only if you switch that on in Setup.
- **Meetings.** Type `meeting` (or say "join the meeting") and the pet listens to your call and
  writes down what is said; `meeting stop` ends it. It does not join as a participant: like
  OpenWhispr, it listens on this computer. Your microphone is "Me", the sound the computer plays
  is "Them", and both are turned into text here by the same Whisper model as voice input. No
  audio is saved. When Zoom, Teams, Webex, FaceTime, Slack, Discord, WhatsApp or a browser keeps
  the microphone, the quest bar opens with a card offering to listen ("Take notes" / "Not this
  one"), or the pet just starts if you switch that on in Setup; it stops by itself when the call
  ends. With the calendar switched on it makes the same offer as a meeting on it starts, with a
  button that opens the meeting's link. See [Meetings](#meetings).

Not built yet: stickies as separate floating windows, sync between machines, launch at login.

## Run it

You need the Rust toolchain in `rust-toolchain.toml` (rustup installs it automatically) and, for
the agent, Node.js 22.19 or newer with Pi:

```sh
npm install -g --ignore-scripts @earendil-works/pi-coding-agent   # the agent; optional
cargo run --release -p workmate
```

Then:

1. Click the pet, or press `Alt+Space`, to open the quest bar. Type `help`.
2. For the agent: tray icon, then **Console**, then **Setup**. Choose a provider and paste your API
   key. It is stored in the credential store (the OS keychain on Linux and Windows; on macOS an
   encrypted, owner-only file in Workmate's data folder, because an ad-hoc-signed rebuild would
   otherwise make the Keychain ask for the login password on every launch) and handed to Pi as an
   environment variable, never written to `settings.json`.

Without Pi or a key, everything except free-form questions still works.

### Platform notes

| Platform | Extra packages | Notes |
|---|---|---|
| macOS | none | Notifications only work from a bundled `.app` (`rune bundle`), not from `cargo run`. |
| Arch | `pacman -S libxkbcommon wayland` | The overlay needs a compositor with layer-shell (Sway, Hyprland, KDE) or X11. |
| Ubuntu | `apt install libxkbcommon0 libwayland-client0` | GNOME on Wayland has no layer-shell, so the pet overlay cannot show there; Workmate opens the console window instead. An X11 session shows the overlay. |
| Windows | Visual Studio C++ build tools | Pi installs as `pi.cmd`; Workmate looks for that on `PATH`. |

Only macOS has been run so far. The code avoids platform-specific calls outside Rune, but Linux
and Windows builds are untested.

## Meetings

Needs a `--features voice` build (the macOS app has it) and the speech model from Setup.

| You type | What happens |
|---|---|
| `meeting`, `join the meeting`, `take notes` | Starts listening. |
| `meeting start Design review` | The same, with a title. |
| `meeting status` | How long it has run and how many lines are written. |
| `meeting stop`, `end the meeting` | Stops, saves the transcript, asks the agent for notes. |
| `meetings` | What the calendar holds for the next day. |

You rarely need to type any of it: the pet offers.

- **The offer card.** When a call is noticed or a meeting on the calendar starts, the quest bar
  opens with a card and a notification is posted. "Take notes" starts listening, "Join and take
  notes" (shown when the calendar event has a Zoom, Meet, Teams, Webex, Chime, Whereby or
  FaceTime link) opens the link first, "Not this one" puts the card away. An unanswered card
  goes when the call ends, or ten minutes into a calendar meeting.
- **The calendar.** Off until you switch on "Reading the calendar" in Setup, under Meetings;
  macOS then asks for access. Workmate reads the calendars the Calendar app shows (add a Google
  or Exchange account under System Settings, Internet Accounts, to have it there) once a minute
  and changes nothing. It counts an event as a meeting when it has a link to join or other
  people invited, and skips all-day, cancelled and declined ones. The offer comes from a minute
  before the start. A call noticed while a meeting is on the calendar takes that meeting's
  title, and a meeting started from the calendar ends with its call like any other.

- **What is kept.** The words only, as `[04:12] Them: ...` lines: in the journal (so `find` and
  the agent's journal tools reach them) and as a Markdown file in the `meetings` folder of the
  data directory. Audio is transcribed a sentence or so at a time and then dropped.
- **Notes.** When the meeting ends the transcript is sent to your chat model with a request for
  a summary, decisions, action items and open questions. This is the one step that leaves the
  computer; switch it off in Setup, under Meetings, to keep the transcript local.
- **Noticing calls.** Every few seconds Workmate asks Core Audio which apps have the microphone
  open. A calling app that holds it for six seconds is a call; the call is over when the app has
  let go for 45 seconds and the other side has been quiet for 30. Setup has switches for
  noticing calls at all and for listening without being asked.
- **Who is "Them".** Everyone else arrives as one mixed sound, so speakers are not told apart.
  Without headphones the microphone hears them too; lines of yours that repeat theirs within
  half a minute are dropped as echo, which is good but not perfect. Headphones avoid it.
- **Tell the others.** Recording or transcribing a call without the other side knowing is
  against the law in some places and bad manners in the rest.

| Platform | The other side of the call | Needs |
|---|---|---|
| macOS 14.6+ | A Core Audio process tap on the output device | Calendar reading is macOS only and needs the bundled app. Microphone, and "System Audio Recording Only" under Screen & System Audio Recording; macOS asks for both the first time. The second is only offered to the bundled app (`scripts/bundle-macos.sh`), not to a `cargo run` from a terminal, where the other side stays silent. |
| Windows | WASAPI loopback | Untested. Calls are not noticed; start with `meeting`. |
| Linux | Not built | The microphone side only. |

Known limits: a headset that is one device for both sound and microphone (most USB headsets;
not AirPods) cannot be tapped, so only your side is heard and the pet says so. The speech model
is English-only as set up and is Whisper "base", which mishears names. Changing the output
device in the middle of a call can stop the other side being heard until the meeting is
restarted. The tap and the echo filter have unit tests and a test on a recorded file, but a
whole live call has not been run yet.

## Computer use

Workmate links the [Cua driver](https://github.com/trycua/cua) (MIT), the driver Hermes Desktop
runs as a separate program, straight into its own binary. Users install nothing else. It is off
in the default build because it is a large dependency:

```sh
cargo run --release -p workmate --features computer-use
```

Then turn it on in the console under **Setup**, **Computer use**. The agent gets a second MCP
server, `workmate computer`, with the driver's window tools.

- **What asks.** Listing and reading windows runs without asking, so screenshots of the windows
  the agent reads go to your model provider. Every click, keystroke, typed text and app launch
  asks first. Lock-screen, log-out and empty-trash key combinations, and typed commands that pipe
  a download into a shell, are always refused.
- **The screen is the way in.** The agent's system prompt tells it to do a screen task as you
  would, by looking at the window and acting in it, and not to go around it: no downloading a
  page's code, reading an app's files or the browser's cache, injecting scripts or measuring
  screenshots with scripts. These rules live in the system prompt (`persona` in
  `crates/core/src/session.rs`) because Pi does not show the model an MCP server's own
  instructions for tools it declares directly; rules sent only that way never arrive.
- **Acting and looking are one step.** Every click, drag, scroll and keystroke answers with a
  picture of the window taken after it (or, with a decisions model and `expect`, a verdict, and
  the picture only when the verdict is not a clear Yes). The agent never needs a second call to
  see what it did. Every picture of a window is taken at one size, so x,y always means a pixel
  of the newest one.
- **Act, then read back.** Before anything is judged from a picture, the answer to an action
  says what the app itself showed of it. Text typed into a known field is read back from the
  field and must be there ("It did not land" otherwise; a password field is never read). An
  action after which nothing in the window changed is said to have done nothing, so it is not
  taken for a step forward and repeated. `expect_control` on any action names a control and
  what it must read (`{"name": "Dark mode", "value": "1"}`), and is checked against the app's
  own controls through the driver's `verify_state`; a miss says what the control reads instead.
- **Controls by name.** `target` on `click`, `double_click`, `right_click`, `type_text` and
  `set_value` is looked up in the window's accessibility tree first: `Save`, `the Search field`,
  `the "Add to queue" button`. When exactly one enabled control has that name the action goes to
  that control by its element token, which is exact and needs no picture and no model. Two
  controls of one name are not guessed between, and a disabled one is reported, not pressed.
  Anything that is a description ("the blue button at the bottom of the dialog") is found in a
  screenshot by the decisions model as before. This works without a decisions model too.
- **It waits as long as the window takes.** After an action the window is watched through
  small pictures a few times a second and is taken to have settled when two looks in a row show
  nothing new, in place of the fixed 700 ms (300 ms in the operating loop) there used to be. A
  part of the window that changes on every look for more than half a second is something
  playing (a video, a spinner) and is left out from then on; a window that shows no change is
  given 600 ms to react; no wait is longer than 3 s. `wait_until` asks its model again only
  when the window has changed.
- **Done is not taken from one picture.** With `expect_control`, `operate` ends when the
  controls read what the goal needs, and not before: a decisions model that says a settings
  pane looks finished is overruled by the switch's own value. Without it, a "done" seen while
  the window was still changing is looked at once more when it has stopped. Three moves in a
  row that change nothing hand the loop back with the reason.
- **One code path on every desktop.** All of the above reaches the screen only through the Cua
  driver's tools (`get_window_state`, `verify_state`, the actions), which read AX on macOS, UI
  Automation on Windows and AT-SPI on Linux and answer in one shape. Nothing in
  `crates/computer` calls a platform API, and roles are compared with each platform's spelling
  taken out (`AXButton`, `push button`, `Button`).
- **Timings.** Each step writes one line to `computer-steps.jsonl` in Workmate's data folder
  with the time of every link: look, find, decide, act, settle, check. It holds tool names,
  times and outcomes only, never what was typed or read. `workmate computer timings` prints
  the median and 90th percentile per tool. `WORKMATE_STEP_LOG` names another file, or is `off`.
- **The chat model plans, the decisions model operates.** With a decisions model set, the agent
  has `operate`: it gives a goal ("every pot is in bloom") and up to eight moves, each with the
  sentence that says when it is the right one and the action it makes. The computer server then
  runs the loop itself: screenshot, one decisions request (is the goal reached, which move
  fits), make the move, look again, with no chat turn in between. It hands back, with the
  picture, when the goal is reached, no move fits, the choice is unsure (under 40%), the moves
  run out (`max_steps`, default 12) or you cancel. One approval covers the loop and is judged by
  its strictest move. A drag can be given as `from_target` plus `by_x`, `by_y`, so the loop can
  steer by small nudges.
- **Adjusting by feel.** `adjust` drags one handle a little, looks, asks the decisions model which way is better, and halves the nudge each time the answer flips, until one visible objective is true. No chat turn sits inside that loop.
- **Built for speed.** A chat turn costs seconds before it says anything, so the loop above keeps
  the chat model out of each move: one decisions request per step answers "done?", "which
  move?" and "where is everything the moves point at?" together. Pictures travel as JPEG (about
  a tenth of a PNG). The chat model's reasoning level is `thinking` in `settings.json`, `low` by
  default (`off`, `minimal`, `low`, `medium`, `high`; empty leaves Pi's own default).
- **Background first.** Input goes to one window and leaves your pointer alone. When that cannot
  work the driver says so, and taking over the mouse and keyboard (`foreground`) is a separate
  request that is labelled in the approval prompt.

- **Esc stops it.** While the agent is working on the screen (a screen call is running, or one
  ended in the last minute), pressing Esc stops the call that is running and keeps every agent's
  screen tools from acting, in every space, until you write to Workmate again. Looking is still
  allowed. The agent is told `[user_interrupted]` and to say where things stand. An Esc the agent
  presses itself does not count, nor one you press while doing a step it handed to you.
- **It gives way to you.** If you typed or pointed within the last second in the app an action is
  meant for (or anywhere, for a `foreground` action), the action waits for you to pause for a
  second and a half, or to switch to another app. After 20 seconds of you still at it, nothing
  is done and the agent is told `[user_busy]`.
- **Your steps stay yours.** For a password, a sign-in code, a permission prompt or a payment the
  agent calls `wait_for_user` with one sentence saying what to do. You get it as a notification
  and in the conversation (and aloud, when replies are spoken). The call returns when you have
  done something and then been still for four seconds, or after its time limit (three minutes
  unless it asks for another). Nothing is typed, clicked or captured while you work. With a
  decisions model the agent can give `done_when`, a sentence checked on a screenshot only once
  you have paused.
- **Where these work.** Esc and giving way ask the system when you last used the keyboard and
  whether Esc is down: on macOS and Windows, with no extra permission. On Linux neither can be
  asked yet, so they do nothing there, and `wait_for_user` works only with a decisions model and
  `done_when` (it then looks at the window every three seconds). All three are new and have run
  only as unit tests on Linux: not yet on a Mac or on Windows.

| Platform | Reads controls through | Needs |
|---|---|---|
| macOS 14+ | Accessibility (AX) | Accessibility and Screen Recording for Workmate in System Settings. Building needs a working Swift toolchain (`swift build` must work). |
| Windows | UI Automation | Nothing. Windows running as administrator cannot be driven. |
| Linux X11 | AT-SPI | Accessibility turned on in the desktop. |
| Linux Wayland | AT-SPI | Sway and other wlroots compositors work best. GNOME and KDE need `--features computer-use-portals` and ask once through the desktop portal; background input there is limited to what AT-SPI can do. |

Building on Linux needs the X11 headers as well (Debian/Ubuntu: `apt install pkg-config libx11-dev
libxi-dev libxtst-dev libxext-dev libwayland-dev libxkbcommon-dev libdbus-1-dev`, plus
`libpipewire-0.3-dev clang` for `computer-use-portals`).

If the macOS build stops in `apple-cf` with "Invalid manifest" and an undefined
`PackageDescription` symbol, the Command Line Tools have leftover files from an older install:
`swift build` fails in an empty package too. Move the `*.private.swiftinterface` files dated
years before their neighbours out of `/Library/Developer/CommandLineTools/usr/lib/swift/pm/`.

How far this has been checked:

- **Linux X11** (container, virtual display): the end-to-end test passes. The real Pi agent,
  driven by a fake model, lists windows and reads one through the approval gate, and the
  screenshot reaches the model as an image.
- **macOS**: builds and starts; the same test runs up to the screenshot, which needs Screen
  Recording for the app running it. Clicking and typing have not been exercised.
- **Windows, Wayland**: not built or run yet.

```sh
cargo test -p workmate-computer --test pi_computer -- --ignored   # needs Pi in pi/ and a desktop session
```

## A server

Workmate can run on a machine that is always on, with no window: `workmate serve`. Devices
linked to it share one journal, and it can run conversations for them.

**On the server**, install Workmate and Pi as on a desktop, set the provider and model in
`settings.json`, and give it its API key in the environment (for example `OPENROUTER_API_KEY`).
Then:

```sh
workmate serve                           # SSH only
workmate serve --listen 127.0.0.1:8787   # and WebSocket, for devices without SSH access
```

**On a desktop that has SSH access to the server:**

Open the console, go to **Setup → Server**, type the address the way you would for SSH
(`you@your-server`) and press **Connect**. The same section shows whether the connection is up,
says in plain words what is wrong when it is not, and has **Disconnect from server**. From a
terminal, `workmate link ssh://you@your-server` and `workmate unlink` do the same and take effect
the next time Workmate starts.

Workmate connects by running `workmate sync` on the server over SSH, so
`workmate` must be on the `PATH` there and your key must log in without a prompt. Nothing is
opened to the network: whoever can SSH in as that user can link, and nobody else. To let a key do
this and nothing more, put `command="workmate sync",restrict` in front of it in
`~/.ssh/authorized_keys`.

**On a device that cannot be given SSH access**, link over WebSocket with an invitation. Put a
TLS proxy (Caddy, nginx, Traefik) in front of the address the server listens on, then:

```sh
workmate invite                               # on the server: prints a code, good for a day, once
workmate link wss://your-server/path CODE     # on the device
```

Or type the `wss://` address under **Setup → Server**: a field for the code appears beside it.

The device trades the code for a token and uses the token from then on. `workmate devices` lists
the devices a server knows and `workmate revoke DEVICE` takes a token away.

What is shared: journal entries, spaces (name, purpose, brief and persona), conversations, and
the list of devices. Each device changes its own copy and the copies merge: ticking a todo on one
device and moving it on another keeps both, and a deleted note stays deleted. What is not shared:
API keys, a space's settings overrides (they hold paths and key names that belong to one
machine), usage and budgets, background jobs, and anything in `machine.json`.

**Conversations on the server.** A conversation belongs to the device whose agent runs it. One
started on the server shows on every device; what you type into it there goes to the server's
agent, which answers with everything it knew before. Its live reply and any approval it is
waiting for show on your device, and you can answer the approval there. This needs a connection:
offline you can read the conversation, and what you type is sent when the connection is back.
The server runs one conversation at a time.

## Where things live

| What | Where |
|---|---|
| Journal, settings | macOS `~/Library/Application Support/Workmate`, Linux `~/.local/share/workmate`, Windows `%APPDATA%\Workmate` |
| The socket a server listens on for SSH sessions | `link/sync.sock` in that folder, open to its owner only |
| This machine's own settings | `machine.json` in that folder: where the pet stands, the hotkeys, the agent's folder, the commands allowed to run unasked, and what the microphone and screen may be used for. `settings.json` holds only what is the same on every machine you use |
| Pi's config and sessions | `pi/` inside that folder, separate from any Pi you use in a terminal |
| Agent's scratch workspace | `workspace/` inside that folder |
| API keys | Linux/Windows: OS keychain, service `dev.workmate.api-key`. macOS: `credentials/<provider>.key` in the data folder, AES-256-GCM encrypted with a key derived from the Mac's hardware UUID (a key left in the Keychain by an older build is moved there on first read and the Keychain item removed). This stops a copied file being read on another Mac; it does not stop another program running as you on this Mac, which the Keychain did |

Set `WORKMATE_HOME` to use a different folder.

To use a local model (Ollama, LM Studio, llama.cpp), add it to `pi/models.json` in the data
folder as Pi's `docs/models.md` describes, then set `provider` and `model` in `settings.json`.

## Layout

```
crates/core   Everything that is not pixels. No UI dependency; builds and tests anywhere.
  journal     SQLite timeline with full-text search
  worklog     The log above the journal: turns and workers' tasks grouped into pieces of work and summed up
  command     Rule-based quest parser
  pomodoro    Focus timer state machine
  roam        Where the pet is on the desktop: wandering, napping, being carried
  approval    Policy for agent tool calls
  session     The pet's brain: input and agent events in, state and effects out
  pi          Client for `pi --mode rpc`
  mcp         MCP server exposing the journal to the agent (`workmate mcp`)
  voice       Preparing a recording for Whisper and tidying what it returns
  meeting     Noticing a call, cutting sound into utterances, the transcript, the calendar agenda
crates/app    The Rune app
  totems      The pets' names and praise lines
  sprite      The pets as pixel art, drawn by code (walk, stand, sleep)
  pet         The sprite on screen
  ui          Companion overlay and console window
  hub         Shared runtime: agent process, voice, notifications, clock
  ear         Voice input: hold the talk key, speak, let go
  meeting     Listening to a meeting, the watcher that notices calls and reads the calendar
  credentials API keys: the OS keychain, or an encrypted owner-only file on macOS
crates/voice  The microphone, the computer's own sound, Whisper and the calendar (EventKit);
              built with `--features voice`
crates/computer  Computer use: the Cua driver behind an MCP server (`workmate computer`); built with `--features computer-use`.
              Also builds `workmate-computer`, the same server alone, for its tests
pi/           The approval-gate extension Pi loads, and a pinned Pi for development
media/        Sprites, animations and screenshots for the website, with a brief for its builder
```

## Tests

```sh
cargo test
```

That covers `crates/core` and `crates/app`. `cargo test -p workmate-computer` builds the Cua driver
as well.

The logic of computer use has its own test set that needs neither the driver nor a desktop, so
it runs the same on macOS, Windows and Linux in a few seconds:

```sh
cargo test -p workmate-computer --no-default-features
```

`crates/computer/src/cases.rs` runs whole calls against a made-up app that answers the driver's
tools, with a scripted stand-in for the decisions model. Every case ends on a check of what the
app's state became (the field holds the text, the switch is on), never on what a tool or a
model said: text that does not land, a press that does nothing, a name two controls share, and
a goal a picture calls done one step early.

The approval gate also has an end-to-end test against the real Pi with a fake local model. It
checks that a denied command never runs and an allowed one does:

```sh
cd pi && npm install --ignore-scripts && cd ..
cargo test -p workmate-core --test pi_gate -- --ignored
```

Every screen can be rendered without a display, which is how the UI is checked:

```sh
cargo run -p workmate -- --list-scenes
cargo run -p workmate -- --scene companion-gate --snap gate.png
```

`worklog` shows the Log tab with a day and a half of work: five entries, two of them made of several turns and workers.
`link-work` and `companion-work` show an opened work line, a queued request and the command
suggestions; `link-first` and `companion-first` a first launch with no agent set up; `link-draft`
an input of several lines.

The meeting screens are scenes too: `companion-meeting` (the offer card), `companion-meeting-live`
and `companion-meeting-notes`. `media/README.md` says how the pictures in `media/` are made from
them.

Voice and meetings have tests that need the speech model and a recording, so they are ignored by
default:

```sh
say -o talk.wav --data-format=LEI16@22050 "We ship on Friday. [[slnc 1800]] Tariro writes the plan."
WORKMATE_VOICE_MODEL="$HOME/Library/Application Support/Workmate/voice/ggml-base.bin" \
WORKMATE_VOICE_WAV=talk.wav cargo test -p workmate-voice a_recorded_conversation -- --ignored --nocapture
```

## Bumping Rune

Rune is pre-release and pinned to one `dev` revision in the root `Cargo.toml`. Change the `rev` on
every Rune line together, then rebuild and re-render the scenes.

## Bumping the Cua driver

The driver is pinned to one revision of `trycua/cua` in `crates/computer/Cargo.toml`. After changing
it, check that the tool names in `crates/core/src/approval.rs` (`COMPUTER_OBSERVE`, `COMPUTER_ACT`)
still match the driver's: a tool missing from both lists is not offered to the agent.

## License

MIT. See [LICENSE](LICENSE).
