# Prompt: build the Workmate landing page

Paste everything below the line to the website-building agent, and give it this whole folder
(the media pack) along with it.

---

Build a single-page landing site for Workmate, a desktop pet that works for you.

## What Workmate is

Workmate is a small pixel-art animal that lives on your desktop, walks along the bottom of your
screen, and does things when you ask. You type to it, or hold a key and talk. It keeps your notes,
todos, stickies and focus timers in a local journal, and with your own AI key it can answer
questions, run commands and operate other apps on your computer, asking before anything risky.
The default pet is an eland. The other pets follow Shona totems (mutupo): lion, elephant, monkey,
zebra, fish eagle, buffalo, crocodile.

## Structure to follow

Model the page's shape on https://freefall.run/ : a very short hero, a numbered "how it works", a
section where the mascot shows what state the agent is in, concrete use cases, an FAQ that answers
trust questions plainly, and an install section. Do not copy its wording, mascot, layout details or
imagery. Workmate has its own identity, described below.

## The media pack you have been given

Use these files. Do not generate, redraw or substitute any animal art or interface screenshots.
Read `README.md` in the pack first: it lists every file, the naming scheme and suggested alt text.

| Use it for | File |
|---|---|
| Nav logo and favicon | `icon-256.png`, `icon-1024.png` |
| Link preview (`og:image`) | `social-card-1200x630.png` |
| Hero image | `screenshots/desktop-quest-bar.png` |
| The pet walking across the page | `animations/mhofu-walk.gif`, or the six frames `sprites/8x/mhofu-walk-0.png` to `-5.png` at 130 ms a frame |
| "It remembers" | `screenshots/console-journal.png` |
| "It acts" / chat | `screenshots/console-link.png`, `screenshots/closeup-quest-bar.png` |
| "You approve" | `screenshots/closeup-approval.png`, `screenshots/desktop-approval.png` |
| Auto-approve mention | `screenshots/closeup-auto-approve.png` |
| Pet states | `animations/mhofu-stand.gif`, `mhofu-walk.gif`, `mhofu-sleep.gif`, and `screenshots/closeup-pet-idle.png` |
| Choose your mutupo | `sprites/lineup-transparent.png` (one row), `sprites/grid-transparent.png` (4x2), or the eight `animations/{pet}-stand.gif` |

Rules for the art:

- Sprites are pixel art. Scale them only by whole multiples with `image-rendering: pixelated`.
  Never smooth, blur, recolour or crop into them. `sprites/1x` is 64x48; `sprites/8x` is 512x384.
- Sprite file names are `{pet}-{pose}-{frame}.png`. Pets: `mhofu`, `shumba`, `nzou`, `soko`,
  `mbizi`, `hungwe`, `nyati`, `ngwena`. Poses: `stand` (2 frames), `walk` (6), `sleep` (2).
- The `desktop-*.png` shots are mock-ups: the pet and its panels are real renders from the app, the
  wallpaper and editor window behind them are drawn placeholders, and all data shown is made up.
  Caption them "Example with made-up data" wherever one is shown large.
- There is no image of voice input or of Workmate operating another app. Do not fake one. Describe
  those features in text, or build a simple HTML/CSS illustration that is clearly a diagram.

## Sections, in order

1. **Nav.** "Workmate" wordmark with the icon. Links: How it works, What it does, Pets, Privacy,
   FAQ, Install. One button: "Download for Mac".
2. **Hero.** Headline of five words or fewer (for example "A pet that does the work"). One-sentence
   subline. Primary button "Download for Mac", secondary "View source". Hero image as above, with
   the walking eland animated along the bottom edge of the section.
3. **How it works**, four steps:
   - *Ask.* Type, or hold Ctrl+Alt+Space and talk.
   - *It remembers.* Everything goes in a journal on your machine.
   - *It acts.* It runs commands and operates apps through an agent.
   - *You approve.* Each risky action waits for Allow or Deny.
4. **What the pet is doing.** The sprite in its states with a one-line caption each: standing,
   walking, sleeping, listening, thinking, working, waiting for your approval. Use the three
   animations for the first three; for the rest reuse the standing sprite with a status tag styled
   like the ones in the screenshots (for example "LISTENING", "THINKING", "AWAITING APPROVAL").
5. **What you can ask.** Six to eight short examples written as things a person would say, such as
   "Note, call Tariro about the invoice", "Start a pomodoro for 25 minutes", "What did I do
   yesterday?", "Open Notes and write up this result", "Trim this clip in half and export it".
6. **Choose your mutupo.** The eight animals with their Shona and English names: Mhofu (eland),
   Shumba (lion), Nzou (elephant), Soko (monkey), Mbizi (zebra), Hungwe (fish eagle), Nyati
   (buffalo), Ngwena (crocodile). One respectful sentence on what a totem is. No invented praise
   poetry.
7. **Yours, on your machine.** Bring your own key (kept in the system keychain, never written to
   disk by Workmate). The journal stays local. Speech is transcribed on the device and no audio is
   saved. Every agent action is logged.
8. **Two models, one job** (short, for technical readers). A chat model plans; an optional fast
   decisions model finds things on screen and checks that each step worked.
9. **FAQ.** Is it free? Do I need an API key? What leaves my computer? Will it take over my mouse?
   How do I stop it? Does it act without asking? Windows or Linux?
10. **Install.** Download button, and "build from source" with the commands.
11. **Footer.** Source link, licence (MIT), "built with Rune and Pi".

## Facts you must keep accurate (do not embellish)

- Tested on macOS only. Linux and Windows builds exist in the code but are untested: say "macOS
  today; Linux and Windows are untested".
- The Mac app is not signed with an Apple Developer ID yet.
- Operating other apps needs the Accessibility and Screen Recording permissions; voice needs the
  microphone.
- Voice input is English only and needs a one-time 148 MB speech model download.
- With auto-approve off, every click, keystroke and command asks first. A session auto-approve
  mode exists and is clearly indicated while on. Some actions are always refused (lock-screen,
  log-out and empty-trash shortcuts).
- No sync between machines yet.
- Privacy wording: "Workmate sends nothing itself; your requests go to the AI provider you choose."
  Make no broader claim.
- No user counts, star counts, testimonials, benchmarks or comparisons with other products. Do not
  invent any.

## Visual direction

- Dark, sci-fi HUD, matching the screenshots: near-black blue background, thin outlined panels with
  corner brackets, glass fills, small uppercase monospace labels.
- Colours, from the app:

  | Use | Hex |
  |---|---|
  | Background | `#050A12` |
  | Cyan (frames, calm) | `#4DE8FF` |
  | Amber (focus, needs you) | `#FFB547` |
  | Green (on, ready, allow) | `#62FFB4` |
  | Red (approval, deny) | `#FF5D73` |
  | Violet | `#B79BFF` |
  | Slate (dim text) | `#6F93A8` |

- The pixel pets are the heroes of the page. Give them room and keep them crisp.
- One accent animation: the eland walks across the bottom of the viewport and can be dragged.
  Respect `prefers-reduced-motion` by standing it still.

## Copy tone

Short, plain, confident. Fragments are fine. Reassuring and specific about safety, never hype. No
exclamation marks.

## Technical

- One static page: semantic HTML, CSS, minimal vanilla JavaScript. No framework, no tracking, no
  externally hosted fonts.
- Copy the pack's files into `/assets/` keeping their folder structure and names.
- Responsive down to 360 px wide. Keyboard accessible, visible focus, WCAG AA contrast, alt text on
  every image (the pack's README suggests some), a skip link.
- Placeholders I will fill in: `{{DOWNLOAD_URL}}` and `{{REPO_URL}}`. The repository is private for
  now, so leave both as placeholders and do not guess them.

## Deliver

The complete page, then two lists: every placeholder left in it, and every claim you were unsure
about.
