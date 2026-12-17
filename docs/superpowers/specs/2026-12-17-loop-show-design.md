# The loop shows what it means (design)

Status: approved by the user on 2026-12-17 and built (uncommitted on the shared checkout). Plan: `docs/superpowers/plans/2026-12-17-loop-show.md`.

## Intent
Wingsuit should be understood without being asked. Today the task loop can only talk
through a short status line (`note`), a spoken or bar `answer`, and an `ask`. It cannot
point at anything on screen. The overlay already draws circles, highlights and
arrow-and-note marks, but only teach mode and one dictation note ever use them, and the
spec's "arrow-and-note and highlight are also used during normal acting" (§7.4) was never
built. The user wants the loop to use the screen to communicate: circle the winning Wordle
row and say "Got it", circle the total it just read, point at the thing it means.

## Goals
- The loop's model can mark things on screen as part of a turn, with a short caption.
- Used at the moments that help: a finished result, a question's answer, and a thing
  worth pointing at while it works.
- Only ever visible to the user: it draws over a window the user can see, never over
  whatever happens to be in front of a background window.

## Non-goals
- No "show me how" or guided lessons. Teach mode is untouched.
- No waiting for the user's click, no new questions to the user.
- No model-invented coordinates and no drawing on pixel-only content (`look`) in v1.
- No shell (Swift) changes: the marks already render.

## Anti-goals
- A mark on the wrong app, or on a covered window.
- Marks that steal focus, eat clicks or move the cursor. They stay click-through.
- Decoration for its own sake: a mark that adds nothing to the ghost cursor or the bar.

## Approaches
1. **A `show` field in the turn JSON (picked).** Sits beside `note`, `answer`, `ask`.
   The model names elements by their numbers from this turn's list; the core picks the
   mark and draws it. One place, same trust model as actions (numbers it was shown).
2. A `point` action among the actions. Rejected: it would run in the batch, in order, and
   fire before the screen it points at exists. Marking is communication, not a move.
3. A separate "annotate" pass after the loop (second model call). Rejected: doubles latency
   and cost, and loses the context the loop already has.

## Design
- **Field:** `show`: `null` or `{"n": [12, 13, 14], "t": [], "text": "Got it"}` (`t`: the follow-up below). `n` is one or more
  element numbers of this turn's list; `text` is optional, clipped to about 40 characters.
  Added to the required-with-null keys in both the cloud and the local schema and prompts.
- **Drawing (core's call):** a circle around the union of the elements' frames, and when
  `text` is given an arrow-and-note pointing at it. Circle plus note is what the
  Wordle example needs; the builder checks it against the snapshots.
- **Bad input:** a number that is not in this turn's list is dropped. If none remain, nothing
  is drawn and the turn goes on. No retry, no error to the model.
- **When it is drawn:** with the turn that carries it, except on a `done` turn, where it is
  drawn only after the done audit accepts the done. A rejected done draws nothing.
- **Visible only:** drawn only if the window is on screen and the marked frame is not
  covered by another on-screen window. Otherwise nothing, silently; the bar and the answer
  still say it. The builder uses the driver's window list (`on_screen`, z-order) and adds the
  covered check to the fake driver for tests.
- **Text lines can be marked too (follow-up, approved 2026-12-17):** the observation numbers
  only actionable elements (buttons, fields, cells, rows). Plain text, images and groups (a "Total"
  label, a word game's tiles and rows) sit in `<text>`. Each `<text>` line that comes from exactly
  one element with a frame now starts with a show-only id (`t7.`, `t8.`, …, numbered on from the
  last element number, so a t-number used as an element number names nothing) and `show` takes them in
  `"t": [numbers]` beside `"n"`. A line whose words appear on several elements gets no id, so a mark
  never lands on the wrong copy (a word game's repeated "1st letter, C, correct" tiles; the row
  group "Row 3" stays unique). t-ids are only for `show`: actions never take them.
- **Clipped to the window:** the circle is cut to the target window's frame (a long text view's
  frame runs past it); nothing is drawn when no part of it is inside.
- **The screen at the mark is read again:** just before drawing, the loop reads the window again
  (as a page when the turn read a page) and draws only if the elements over the mark are the
  ones the model read: same roles and words, within 4 points of where they were. A dialog that
  opened while the model wrote its answer (a game's end screen opens about two seconds after the
  win), a scroll, or new words under the mark draw nothing. The cloud prompt tells the model to
  close a pop-up that covers what it would mark first, and mark it on a later turn.
- **Lifetime:** the existing `bar.mark_ttl_ms`. Stop and a new request clear it like any mark.
- **Privacy:** nothing new. Blackout apps are never observed, so they have no elements to mark.
  Local-only mode is unaffected (marks stay on the machine).
- **Trace:** each shown mark writes an `overlay.shown` span with its kind, so traces can
  tell whether the loop communicated.

## Tests (hermetic, written first)
With `FakeDriver`, `FakeLlm` and the capturing UI: a turn with `show` draws a circle and a
note at the union of the right frames; unknown numbers draw nothing; a covered or off-screen
window draws nothing; a done turn draws only after the audit accepts; a rejected done draws
nothing; both prompts and schemas carry the field; the span is written. The user's own live
check is the Wordle run.

## Constraints and your calls to check
- `crates/pilot/src/drive.rs` and the prompts have a large uncommitted refactor from another
  session in the shared checkout. This work lands on top of it without touching its files'
  unrelated lines, and the landing goes through a snapshot commit with the user's say-so.
- My call: circle plus note rather than a highlight box. My call: the model never picks the
  mark style. My call: no `show` for `look` (pixels) in v1.

## Left to the builder
Exact caption wording rules in the prompt, the covered-window check details, and the
placement of the note relative to the circle.
