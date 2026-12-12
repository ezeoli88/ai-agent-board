# Spec screen, chat and document side by side: design

Date: 2026-12-12 · Size: small change · Status: approved (option A, picked by the user from mockups)

## Intent

When the refine agent proposes the brief, it appears above the chat and pushes the
chat down. On a real spec the brief was 6,687 px tall, its confirm button was out of
view, and the user did not see how to get to step 2. The user's rule: **the chat does
not move when the brief appears.**

## Goals

- The chat keeps its place and size through steps 1, 2 and 3.
- The brief, and later the spec, has its own place with its own scroll.
- What to do next, and its button, are always on screen when the brief is ready.

## Non-goals

A URL for the brief. Changes to `sent`/`closed` (no chat there). Server changes.
Confirming the brief automatically: the confirm stays an explicit decision.

## Approaches

| | Trade-off |
|---|---|
| **A. Side by side (picked)** | Read the brief and ask for changes at the same time. Less width for the brief, so narrow panels need tabs. |
| B. Tabs | Full width for the brief, same on phones. Never both at once. |
| C. Separate page | Best for reading, has a link. Asking for changes means going back. |

## Design

**One shared two-pane layout** used by `RefineStage`, `GenerateStage` and
`ValidateStage`: chat on the left (about 5/12), document on the right (about 7/12),
both as tall as the panel, each with its own scroll. The part of a pane that scrolls has
a minimum height. Where the fixed parts around it leave less than that (a short window, a
long failure reason with many files), the panes get taller and the outer panel scrolls.

**Width.** The panel's own width decides, not the window's (the sidebar and the spec
list take up to 600 px): a container query, side by side from 45rem, so that a 1366 px
window has both panes (`--container-panes` in `globals.css`). Below that, two
tabs, the chat and the document, in the same space. Both panes stay mounted, so a half
written answer or an open edit survives a tab change. The tab a spec opens on: the
document when there is one to act on (brief ready, or step 2 or 3), otherwise the chat.
A brief that arrives while the user is on the chat tab does not switch tabs; its tab is
marked "Ready". In steps 2 and 3 the tab of the spec is marked "Your turn" whenever no
agent runs.

**Failures and warnings show in both tabs.** In steps 2 and 3 the chat says above its
input how the last run ended ("Agent run failed", "2 gaps", "Ready to code") with an
"Open the spec" button; Retry stays next to the spec. In step 1 the chat also shows the
security warnings. Side by side neither is there: the other pane has them.

**Scroll of the chat.** A chat or a log that is at its end stays there when the window
or the tab changes. When the user has scrolled up it stays where it was, until there is a
new message or a run starts.

**Left pane, the chat.** Conversation, live log while refining, and the answer box
always at the bottom. In step 1 the "Not started" and "Agent run failed / Retry" box
sits right above the answer box, so it is always visible. When the brief is ready, the
list ends with a short note saying so and what to do (shown by the dashboard, not
stored), because the server adds no message for it; in the tabs layout it has a button
that opens the brief.

In step 1 the answer box also holds the attachments: a paperclip button next to the text
field, and the attached files above it (name, size, remove), in a list with a maximum
height. Only the refine agent reads them, so the chat of steps 2 and 3 has no button.
Adding a file starts no run: a short text says that the agent has not read it and that it
takes a message, before confirming if the brief is ready, because the run that writes the
spec gets no files. Send, "Clarify idea" and Retry wait while a file uploads.

**Right pane, step 1.** Until the brief is ready: checklist, and the "Previous spec"
block for legacy specs. Once it is ready: the brief, with a fixed bar on top (title,
"This is the brief, not the spec yet. Confirm it to write the spec.", Edit, "Confirm
and write spec"). When the run that was changing the brief fails or is stopped, the bar
also says that the change was not made; the earlier brief can still be confirmed. Security
warnings from the checklist stay visible next to the brief, and the "Previous spec" block
is below it: after "Edit brief" it is the only place to read the spec.

**Right pane, steps 2 and 3.** What the main column shows today (run status and log,
validation result, spec, tasks), with the confirmed brief collapsed on top.

**What goes away.** The `scrollIntoView` handling that moved the outer panel, and the
sticky bar and scroll-to-brief added earlier the same day: with separate scrolls the
chat only scrolls its own list.

## Left to the builder

Component names, exact spacing, the wording of the note, how the tabs are built as long
as they work with keyboard and screen readers.
