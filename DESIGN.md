# Workmate: design direction

Version 1, December 2026. It replaces section 4 (visual language) of the UX brief and changes the
structure in sections 6 to 10. The rules in section 14 of the brief still hold.

Items marked **[new]** are not in the prototype yet. Everything else can be seen working there.

---

## 1. The idea

**A quiet, clear interface around one living thing.**

The pet is the only loud element. It is pixel art, full of colour and character. Everything around
it is calm: soft glass, plain words, plenty of space, one accent colour. The contrast between the
two is the look. If the interface starts to compete with the pet, take something away.

Three words to test every screen against:

| Word | It means | It fails when |
|---|---|---|
| **Clean** | One main thing per screen. Space separates things before lines do. | Two elements shout at once, or a box sits inside a box inside a box. |
| **Intuitive** | A new user can guess what happens next without help. | A feature can only be found by knowing its command. |
| **Alive** | The pet shows the state. Every action gets an answer you can see. | Something changes and nothing on screen reacts. |

---

## 2. Principles

1. **The pet speaks first.** Show state through its pose and the accent colour, then an icon, then
   words. All three always agree.
2. **One primary button per view.** It is filled. Everything else is grey or plain text.
3. **Show the short version.** One line first, details on a press. This applies to work, logs,
   approvals and settings.
4. **Typing is fast, but never required.** Every command has a button, and `/` lists them all.
5. **Undo beats "Are you sure?"** Act at once and offer Undo for seven seconds. Ask first only when
   something cannot be undone or touches the user's machine.
6. **Colour never works alone.** It always comes with an icon or a word.
7. **Spend delight carefully.** One special moment at a time, and never in the way of an answer.

---

## 3. Colour

Neutral surfaces with a single accent that follows the pet's mood.

### Surfaces

| Token | Light | Dark | Use |
|---|---|---|---|
| `ink` | `#1D1D1F` | `#F5F5F7` | Main text |
| `sub` | `#5C5C63` | `#ADADB5` | Secondary text |
| `line` | black 10% | white 12% | Hairlines |
| `fill` | black 5% | white 8% | Quiet controls, hover |
| `fill-strong` | black 9% | white 14% | Neutral buttons, selected rows |
| `window` | `#FFFFFF` | `#1E1E21` | Console background |
| `card` | `#F6F6F8` | `#29292D` | Lists and cards |
| `glass` | `#FAFAFC` 82% | `#242429` 80% | Overlay panels, with a 36 px blur |

### Mood accents

`tint` is for text and icons. `fill` sits behind white text.

| Mood | Tint, light | Tint, dark | Fill | Icon | Words |
|---|---|---|---|---|---|
| Calm | `#0068A8` | `#74C7FF` | `#0071B2` | none | Standing by |
| Thinking | `#7139C9` | `#C9ABFF` | `#7A44CF` | spinner | Running a command |
| Waiting for you | `#C4232C` | `#FF8A84` | `#D0282F` | shield | Waiting for your OK |
| Focused | `#9C5300` | `#FFB75E` | `#A95C00` | clock | Focus 16:00 |
| Happy | `#1B7638` | `#67DD8C` | `#1F8043` | tick | Done |
| Sleeping | `#55626D` | `#A9B6C1` | `#5B6873` | moon | Resting |

### Rules

- **Red means "I need you" or "this removes something".** Nothing else is red.
- **Orange means focus time.** Warnings use yellow with a triangle. Auto-approve has its own pale
  amber pill with a shield. Stickies look like paper.
- The user's own message bubbles keep one colour. They do not change with the mood.
- A space may set its own accent. Waiting and Sleeping ignore it, so they always look the same.
- Text contrast is at least 4.5:1 in both themes, checked over the brightest and darkest wallpaper.

---

## 4. Type

The system font: SF Pro on Mac, Segoe UI on Windows, Inter elsewhere. Monospace is only for
commands, file paths and code.

| Style | Size and weight | Use |
|---|---|---|
| Title | 22, bold | Settings pane, space name |
| Heading | 17, bold | Day groups, sections |
| Name | 16 to 18, bold | The pet, window title |
| Input | 16, regular | The quest bar and console input |
| Body | 15, regular | Conversation, lists |
| Small | 13, regular or medium | Hints, times, status |

- Nothing is smaller than 13.
- Sentence case everywhere. No uppercase labels and no wide tracking.
- Clocks, money and counts use fixed-width figures so they do not jump.
- Long text stays under about 70 characters a line.

---

## 5. Shape, space and depth

| Thing | Value |
|---|---|
| Spacing steps | 4, 8, 12, 16, 24, 40 |
| Corner radius | Quest bar 24, cards 14 to 18, window 14, fields 10, buttons fully round |
| Button height | 36, small 32, touch 44 |
| List row height | At least 48 |
| Quest bar | 400 wide by default, 320 to 960 |
| Console | 236 sidebar, content up to 720 wide |

- **Glass is only for things that float over the desktop.** The console is solid, for reading.
- One soft shadow for floating panels. Cards inside a window have none.
- Group with space and a shared background. Use a hairline only between rows of a list.
- The corner brackets, glow and gradient rules from the old look are gone.

---

## 6. Motion

Motion explains where something came from. It is quick and slightly springy.

| Moment | Motion | Time |
|---|---|---|
| Quest bar, bubble or card appears | Scales from 95% and rises 8 px | 320 ms, soft spring |
| Console opens | Scales from 97% with a fade | 280 ms |
| Banner arrives | Slides in from the right | 400 ms |
| Button pressed | Shrinks to 96% | 120 ms |
| Pet picked up | Lifts 4 px, shadow stays on the ground | 150 ms |
| Waiting or thinking | The glow under the pet breathes | 1.4 s loop |

Spring curve: `cubic-bezier(.2, 1.1, .3, 1)`.

With Reduce motion on, everything simply appears and the pet stands still. No information is lost.

---

## 7. Where the wow comes from

The first two carry the product. The rest are small surprises that reward daily use.

1. **The pet is really there.** It strolls along your desktop, turns the way it walks, lies down
   when you leave, and stays wherever you put it down.
2. **The room changes when it needs you.** On an approval, the glow, the quest bar's edge and the
   status turn red together, and the exact command is in front of you. One key answers it and the
   calm returns.
3. **Entering a space changes the animal.** An eland becomes a lion, and the accent changes with
   it. **[new]** Let the old animal walk off one side while the new one walks in from the other.
4. **Work folds itself away.** A live line counts steps, the reply writes itself, then everything
   settles into one sentence with its time and cost.
5. **Finishing feels good.** Green for six seconds. **[new]** The pet gives one small hop.
6. **It greets you properly.** The totem's praise line appears on a fresh conversation.
   **[new]** On first launch the pet walks in from the edge, stops, and says it.
7. **It wakes for you. [new]** Move the pointer near a sleeping pet and it lifts its head before
   you press.
8. **Sound, off by default. [new]** Three short, soft sounds: needs you, finished, time is up.

**Keep it tasteful:** no confetti, no bouncing for attention, no effect longer than a second except
the glow and the pet's own walk. If a user would be annoyed on the twentieth time, cut it.

---

## 8. Structure

### Companion

One column above the pet, or below it when there is no room:

1. The quest bar, or the speech bubble when it is closed
2. A status pill, only when there is something to say
3. The auto-approve pill, whenever that mode is on

Stickies float freely on the desktop and can be dragged.

### Quest bar

From top to bottom: name and status, conversation, any card that needs an answer, input. The
header has shortcuts to Activity, Journal and the console. Under the input: key hints, today's
spend, the current model.

### Console

A sidebar replaces the eight tabs:

| Every day | Now and then | Rarely |
|---|---|---|
| Chat | Conversations | Settings |
| Activity | Spaces | |
| Journal | Skills | |

- **Activity** joins Agents and Log: *Now* at the top, then *Since you last looked*, then by day.
- **Spaces** is a set of cards. Pressing one opens a single editor; each box saves when you leave it, never at each keystroke (a half-typed budget cap or model name must not take effect).
- **Settings** has ten short panes: Agent, Your mutupo, Permissions, Voice, Meetings, Computer use,
  Budget, Appearance, Server, Advanced.

---

## 9. Key components

**Approval card.** Shield, "Mhofu needs your OK", what it wants in a sentence, the exact command in
a code box, then **Deny** and **Allow once** at equal size. "Always allow this" and "Stop asking"
sit behind the arrow. The buttons ignore input for the first 0.4 seconds, so a key or click meant
for something else cannot approve it.

**Work line.** While running: spinner, what it is doing, step count. When finished: "Done in 1m 5s ·
4 steps, 1 failed · $0.06". Press to see every step.

**Input.** A round field with commands on the left, voice and send on the right. Send becomes a red
Stop while work runs and the field is empty.

**Switch row.** The whole row is the target: a title, then one sentence saying what on or off means.

**Toast.** One line at the bottom centre. With Undo it stays seven seconds, otherwise under three.

**Empty state.** One icon, one sentence, and an example to try. Never a blank page.

---

## 10. Words

- The pet says "I". Keep sentences short and concrete.
- Name buttons after what happens: "Allow once", "Take notes", "Create space".
- Errors say what is wrong, then what to do.
- Say what leaves the computer right beside the control that sends it.

| Instead of | Write |
|---|---|
| AWAITING APPROVAL | Waiting for your OK |
| RUNNING BASH | Running a command |
| Budget exhausted | Home lab has used its $2.00 for today. Raise the cap in Spaces, or switch to another space. |
| Are you sure? | Client Acme archived. **Undo** |

---

## 11. Pixel art

- 64 × 48 art pixels, shown only at whole-number scale. 3× on the desktop, 2× in the sidebar, 1× in
  lists.
- Never blur, rotate or smooth it. Mirroring it to face left is fine.
- Pixels belong to the animals only. Icons, buttons and type stay smooth.
- Each animal must be recognisable by outline alone.

---

## 12. Do and don't

| Do | Don't |
|---|---|
| Leave empty space empty | Fill it with stats or tips |
| Use one accent at a time | Mix several bright colours in one panel |
| Use one filled button | Put two filled buttons side by side, except green Allow beside grey Deny |
| Put advanced options in Advanced | Mix them into first-run steps |
| Let the pet show the mood | Add mascots, badges or emoji |

---

## 13. Ready-to-ship check

A screen is done when every answer is yes.

- [ ] Can someone new say what this screen is for within three seconds?
- [ ] Is there only one obvious next step?
- [ ] Can it be done with the keyboard alone, and with the mouse alone?
- [ ] Is the state clear in greyscale?
- [ ] Does it hold up in light, dark, high contrast, larger text and reduced motion?
- [ ] Is it readable over a very bright and a very busy wallpaper?
- [ ] Can every removal be undone?
- [ ] Does it handle empty, loading, offline and failed?
- [ ] Is there anything left to take away?

---

## 14. Build order

1. Colour, type and spacing tokens, with both themes
2. Quest bar, input and approval card, since most use happens there
3. Status pill, speech bubble and the mood glow
4. Console sidebar, Chat and Activity
5. Settings panes and Spaces
6. The **[new]** moments in section 7, one at a time, each tried for a week before it stays
