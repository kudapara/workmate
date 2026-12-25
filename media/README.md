# Workmate media pack

Everything here was rendered by Workmate itself. The pets come from the app's sprite renderer and
the interface shots from its built-in demo scenes, so they match the real app pixel for pixel.

**The desktop shots are mock-ups.** The pet and its panels are real renders; the wallpaper and the
editor window behind them are drawn placeholders. All names and data shown are made up.

## What is in here

| Folder / file | Contents |
|---|---|
| `sprites/1x/` | Every pet, pose and frame at native size (64x48), transparent PNG. Scale these with nearest-neighbour only (`image-rendering: pixelated`). |
| `sprites/8x/` | The same at 512x384, already scaled with hard pixel edges. |
| `sprites/lineup-transparent.png`, `lineup-dark.png`, `grid-transparent.png` | All eight pets standing: one row, one row on the app's background, and a 4x2 grid. |
| `animations/` | Looping transparent GIFs: `{pet}-walk.gif`, `{pet}-stand.gif`, `{pet}-sleep.gif`. |
| `screenshots/console-*.png` | The console window: chat (`link`), journal, an approval prompt (`gate`), and the bare panel (`sheet`). |
| `screenshots/desktop-*.png` | The pet on a desktop: idle, quest bar open, asking for approval, auto-approve on, and the three meeting moments below. 2560x1600. |
| `screenshots/app-*.png` | The interface as it is now (25 December 2026), used in the project README: `app-chat`, `app-approval`, `app-worklog`, `app-journal` and `app-setup` are the console (1800x1440; `app-worklog` is the `worklog` scene); `app-quest-bar` and `app-meeting-notes` are the quest bar above the pet, cropped. |
| `screenshots/closeup-*.png` | Tight crops of the same, for feature sections. |
| `screenshots/*-meeting-offer.png` | **New.** A meeting on the calendar is starting; the pet's card offers "Join and take notes", "Take notes" or "Not this one". `desktop-` and `closeup-`. |
| `screenshots/*-meeting-live.png` | **New.** Twelve minutes into a meeting: the pet says it is listening, and its tag reads "MEETING 12:04 · 37 LINES". `desktop-` and `closeup-`. |
| `screenshots/*-meeting-notes.png` | **New.** The meeting is over and the notes are written: summary, decisions, action items, open questions. `desktop-`, `closeup-`, and `console-` (the console window, 2080x1440). |
| `icon-1024.png`, `icon-256.png` | App icon: the eland in a cyan frame. |
| `social-card-1200x630.png` | Link preview image. |
| `LANDING_PAGE_PROMPT.md` | The brief for a website-building agent, written around the files in this pack. |

Sprite file names are `{pet}-{pose}-{frame}.png`. Poses: `stand` (2 frames), `walk` (6), `sleep` (2).
Walk plays at about 130 ms a frame, stand at 700 ms, sleep at 1300 ms.

## What changed in this pack (24 December 2026)

Workmate now sits in on meetings. Seven screenshots were added, all named `*-meeting-*`; nothing
else was touched. The page needs a meetings section and a few changed facts: see "Meetings" in
`LANDING_PAGE_PROMPT.md`, which is updated to match.

The older `console-*.png` shots show an earlier console with fewer tabs (the app has since gained
Agents, Sessions and Skills). They are still fine at small sizes. `console-meeting-notes.png` shows
the console as it is now.

## The pets

| File name | Shona name | Animal |
|---|---|---|
| `mhofu` | Mhofu | eland (the default) |
| `shumba` | Shumba | lion |
| `nzou` | Nzou | elephant |
| `soko` | Soko | monkey |
| `mbizi` | Mbizi | zebra |
| `hungwe` | Hungwe | fish eagle |
| `nyati` | Nyati | buffalo |
| `ngwena` | Ngwena | crocodile |

## Colours

| Use | Hex |
|---|---|
| Cyan (frames, calm) | `#4DE8FF` |
| Amber (focus, needs you) | `#FFB547` |
| Green (on, ready, allow) | `#62FFB4` |
| Red (approval, deny) | `#FF5D73` |
| Violet | `#B79BFF` |
| Slate (dim text) | `#6F93A8` |
| Background | near-black blue, about `#050A12` |

Accent values are the app's own (`crates/app/src/theme.rs`).

## Suggested alt text

- `desktop-quest-bar.png`: "A pixel-art eland stands at the bottom of a desktop. Above it, a small panel shows typed requests and replies, and a focus timer reads 16:00."
- `desktop-approval.png`: "The pet's panel asks for permission to run a shell command, with buttons to allow once, always allow, or deny."
- `desktop-meeting-offer.png`: "A panel beside the pixel-art eland says a meeting called Design review is about to start, with buttons to join and take notes, take notes, or skip it."
- `closeup-meeting-live.png`: "The eland stands under a speech panel saying it is listening to the Design review meeting. A tag reads: meeting, 12 minutes 4 seconds, 37 lines."
- `desktop-meeting-notes.png`: "The pet's panel shows meeting notes: a summary, two decisions, action items and an open question."
- `lineup-dark.png`: "Eight pixel-art animals in a row: eland, lion, elephant, monkey, zebra, fish eagle, buffalo and crocodile."

## Regenerating

`workmate sprites DIR [SCALE]` exports the sprites. Interface shots come from
`workmate --snap OUT.png --scene NAME` (scenes: `workmate --list-scenes`). The meeting scenes are
`companion-meeting`, `companion-meeting-live`, `companion-meeting-notes` and `link-meeting-notes`.

The desktop shots are a companion scene laid over the drawn desktop. Snapshot the scene twice at
`--size 1280x800`, once with `WORKMATE_SNAP_BACKDROP=000000` and once with `ffffff`: the
difference between the two is the overlay's transparency, so the black one can be added to the
desktop picture darkened by it. The close-ups are crops of the result.
