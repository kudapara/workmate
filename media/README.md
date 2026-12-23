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
| `screenshots/desktop-*.png` | The pet on a desktop: idle, quest bar open, asking for approval, auto-approve on. 2560x1600. |
| `screenshots/closeup-*.png` | Tight crops of the same four, for feature sections. |
| `icon-1024.png`, `icon-256.png` | App icon: the eland in a cyan frame. |
| `social-card-1200x630.png` | Link preview image. |
| `LANDING_PAGE_PROMPT.md` | The brief for a website-building agent, written around the files in this pack. |

Sprite file names are `{pet}-{pose}-{frame}.png`. Poses: `stand` (2 frames), `walk` (6), `sleep` (2).
Walk plays at about 130 ms a frame, stand at 700 ms, sleep at 1300 ms.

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
- `lineup-dark.png`: "Eight pixel-art animals in a row: eland, lion, elephant, monkey, zebra, fish eagle, buffalo and crocodile."

## Regenerating

`workmate sprites DIR [SCALE]` exports the sprites. Interface shots come from
`workmate --snap OUT.png --scene NAME` (scenes: `workmate --list-scenes`).
