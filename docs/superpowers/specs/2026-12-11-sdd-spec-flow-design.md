# SDD Spec Flow: Refine → Generate → Validate → Implement

Date: 2026-12-11 · Status: draft for approval · Branch: `poc-spec-imple`

## 1. Intent and why

Bring part of the SDD model from the `sdd-plugin` (github.com/molivera-proguide/sdd-plugin, Claude Code plugin with seven `/sdd:*` commands) into agent-board: **status, refine, generate, validate and implement**. **Review and metrics stay out.**

Why: today a spec starts from plain text only and always ends in **one** task. Two things are missing:

1. **Input material.** The user cannot attach files (notes, wireframes, HTML, screenshots) when starting a spec.
2. **Breaking a spec into implementable tasks.** There is no "generate" step; the whole spec becomes a single task.

This **replaces** the current spec flow (idea → technical spec → one task). The Specs section covers Refine → Generate → Validate and ends in "Send to Tasks". Implementation happens in the Tasks section, which keeps its columns.

## 2. Goals, non-goals, anti-goals

**Goals**
- Start a spec with text plus attached files.
- Refine: an agent turns the input into a confirmed brief that is clear in six categories, asking the user one question at a time through the existing spec chat.
- Generate: an agent produces a spec (user stories with Given/When/Then criteria, out of scope, approach, project commands) and an ordered list of vertical tasks, each declaring the files it touches.
- Validate: an agent checks that the brief is covered by the spec and the tasks, lists gaps, and blocks "Send to Tasks" until gaps are zero or the user explicitly overrides.
- Implement: the spec's tasks run one after another on **one spec branch, directly in the user's checkout**, one commit per task, test-first; at the end one card in Tasks holds the review of the whole branch and creates **one PR**.
- Status: the state of each spec is shown visually (stepper), derived deterministically from the database. No agent call.

**Non-goals (v1)**
- The plugin's `review` and `metrics` commands, telemetry, effort reports, the metrics ledger file.
- Owners, sprints, the feature registry and "collision between owners" checks (agent-board is single-user, local).
- `constitution.md` and `plan.md` as separate artifacts; artifacts as files inside the repo (`specs/NNN/...`).
- Compatibility with the CLI plugin (continuing a spec with `/sdd:*` in Claude Code).
- Editing generated tasks by hand. They are adjusted by asking the agent in the chat. The spec text stays editable, as today.
- Enforcing `touches`: the plugin stops when a task needs an undeclared file. Here `touches` is informative only.
- Running a spec's tasks in parallel, or on separate branches/PRs.

**Anti-goals (failure even if it "works")**
- Any loss of the user's uncommitted work. On 2026-12-10 an agent wiped this checkout through a server endpoint (see `AGENTS.md`). Implement now runs in the user's real checkout, by the user's explicit decision, so this risk is central.
- An agent commit that contains the user's pre-existing uncommitted work (prevented by the clean-tree precheck). Edits the user makes *while* a task runs do end up in that task's commit: the user accepted this cost with the banner warning; the server mitigates it by flagging changed files outside the task's `touches` (§7.4).
- The server pushing, committing or running an agent on a branch other than the spec branch.
- The server silently reverting, cleaning or resetting anything in the checkout.

## 3. Constraints

- Backend: Rust + Axum (`packages/server-rs`), SQLite with migrations in `src/db/migrations.rs` (currently up to migration 14). Frontend: Vite + React SPA (`packages/dashboard`), TanStack Query, Zustand stores. Shared zod schemas in `packages/shared/src/schemas`.
- Multi-CLI: claude-code, codex, copilot, gemini (agy). Any change in `agent/cli_runner.rs` or `services/agent_detection_service.rs` must follow the **CLI Integration Cross-Check** in `CLAUDE.md` (one match arm per CLI, no shared side effects).
- Working-tree safety rules in `AGENTS.md` apply to building and testing this feature. Tests that run git must use a throwaway repo in a temp dir, never this checkout.
- Loose (non-spec) tasks keep working exactly as today, in their own worktrees.

## 4. Approaches considered (decided in conversation)

| # | Question | Options considered | Picked | Why |
|---|---|---|---|---|
| 1 | How a spec's tasks run | (a) created, user launches each in order, each with own branch/PR; (b) automatic chain, each task branched from the previous one; (c) **one branch per spec, tasks sequential, one PR** | (c), by the user | Matches the plugin's implement loop; one coherent PR per feature. Cost: one big PR. |
| 2 | Where the spec branch lives | (a) one worktree per spec; (b) **directly in the user's checkout** | (b), by the user, after the risks were laid out | The user sees changes live with their own deps and dev server. Cost: requires a clean tree, the user must not edit the repo while it runs, and it is the incident scenario. Mitigated by the guards in §7.4. |
| 3 | Specs section layout | columns per stage; board + stepper drawer; page per spec; then, without columns: **list + open spec (master-detail)**; grouped list + page; grid + drawer | master-detail, by the user | Refine is mostly a conversation with files; chat, brief progress and attachments need to be visible together, and switching specs should be one click. |
| 4 | How spec tasks appear in Tasks | cards wait together in In Review; **one card per task + one "spec PR" card**; one container card per spec | card per task + spec PR card, by the user | Each card tells the truth about its own work; one place to review and create the PR; the PR card can reuse the existing review → approve → PR flow. |
| 5 | Who drives the chain | **server-driven (each task is its own agent run)**; one long agent session looping over all tasks | server-driven (my call) | Each task card needs its own status, logs and failure point. A single session would need progress parsing and has murky failure handling. |
| 6 | Where artifacts live | **database**; files in the repo | database (my call) | Consistent with today's spec model; writing to the repo would add commits and more checkout risk. |

## 5. Mapping from the plugin

| Plugin | agent-board |
|---|---|
| `drafts/` folder | Files attached to the spec, stored under the agent-board data dir (never the repo) |
| `/sdd:refine` → `input.md` | Refine stage → `brief` (markdown, six categories), confirmed by the user |
| `/sdd:generate` → constitution, spec, plan, tasks, registry | Generate stage → spec document + ordered task list (JSON) stored on the spec. Project commands (test/lint/build) go inside the spec document. No constitution/plan/registry. |
| `/sdd:validate` → `## Validate` block in metrics file | Validate stage → validation result stored on the spec (gaps, coverage, iteration) |
| `## Gate Override` | "Send anyway" action, stored on the spec (who/when, which validation iteration) |
| `/sdd:implement` (TDD loop, checkboxes, `## Implement` block) | Server-driven chain over Task rows in the user's checkout; one commit per task; task status replaces checkboxes |
| `/sdd:status` dispatcher | Stepper in the Specs panel + stage badge in the list, derived from DB state |
| `/sdd:review`, `/sdd:metrics`, CLOSED via review | Out. The spec closes when its PR is merged. The existing human review of the diff on the spec PR card takes review's place. |

## 6. Spec lifecycle

A spec has a **stage** (where it is in the flow) separate from its **run state** (whether an agent is running for it). Today's `SpecStatus` (`draft | generating | ready | failed | cancelled`) mixes both; the builder decides whether to add a `stage` column and keep `status` as run state, or replace it. Semantics:

- **Stages:** `refine` → `generate` → `validate` → `sent` (tasks created, chain running or done) → `closed` (PR merged).
- **Run state:** idle, running, failed, cancelled, per current agent run.

Transitions (each user decision point is an explicit button; the stepper always shows "next step"):

1. **Create** (title optional, text, files, agent/model/effort) → stage `refine`, refine agent starts.
2. **Refine** loop: agent asks one question → user answers in chat → agent updates the six-category state and asks the next. When all six are clear, the agent proposes the full brief. User **confirms** (brief editable before confirming) → stage `generate`, generate agent starts. *(my call: generate starts on confirm)*
3. **Generate** done → stage `validate`, validate agent starts automatically *(my call: validate is a check with no user decision, so it runs right after generate)*.
4. **Validate** result:
   - 0 gaps → "Send to Tasks" enabled.
   - gaps > 0 → "Adjust in chat" (user message → generate re-runs with the feedback → validate re-runs) or "Send anyway" (override recorded).
5. **Send to Tasks** → runs the implement precheck (§7.4). If it fails, nothing is created and the panel shows why (e.g. the list of uncommitted files). If it passes: creates the task rows, creates the spec branch, starts the chain → stage `sent`.
6. PR merged (existing `pr-merged` path) → stage `closed`.

Going back:
- **Edit brief** after confirmation → back to `refine`; the generated spec, tasks and validation are marked stale and must be regenerated.
- Editing the spec text by hand in `generate`/`validate` → validation becomes stale; validate must re-run before sending.

## 7. Design

### 7.1 Data model (proposed; builder may refine names)

- **specs**: add `stage`; `brief` (markdown); `brief_state` (JSON: six categories → `clear | ambiguous | missing`); generated spec document (reuse `draft_spec` / `final_spec`, where `final_spec` keeps meaning "user's edit"); `generated_tasks` (JSON list, see below); `validation` (JSON: iteration, coverage %, gaps `[{id: "V001", kind: "partial"|"missing", artifact: "spec"|"tasks"|"brief", description}]`, created_at); `override` (JSON or columns: validation iteration, timestamp); `branch_name`, `base_branch`, `base_commit`; `pr_task_id`.
- **spec_attachments** (new table): `id, spec_id (FK, cascade), filename, mime_type, size_bytes, stored_path, created_at`. Files live in `<data_dir>/spec-attachments/<spec_id>/`. Deleting a spec deletes its files.
- **generated task item** (JSON, before sending): `{ id: "T001", title, description, user_story: "US-1" | null, touches: ["path/a", ...] }`, max 40, ordered.
- **tasks**: `spec_id` already exists. Add `kind` (`standard` | `spec_task` | `spec_pr`), `spec_order` (int), `touches` (JSON), `commit_sha`. Spec tasks are created from `generated_tasks` on "Send to Tasks".
- **Existing data**: specs that already have a `task_id` → stage `sent` (legacy single task, shown under "Sent to Tasks"); all others → stage `refine`. `specs.task_id` stays for legacy rows.

### 7.2 Attachments

- Upload when creating a spec and later from the Refine panel. Allowed: `.md`, `.txt`, `.html`, `.png`, `.jpg/.jpeg`, `.pdf`; up to ~10 MB each *(my call)*.
- Server needs multipart support (axum `multipart` feature is not enabled today; there is no upload code anywhere in the project yet).
- The agent receives absolute paths in the prompt. **Open technical points for the builder:**
  - The attachments live outside the repo `cwd`. Today's prompts say there is nothing useful above the workspace and include a FORBIDDEN section; the refine/generate prompts must explicitly allow reading these paths and nothing else outside the repo.
  - Some CLIs may need flags to read outside `cwd` (e.g. an extra allowed dir) or to receive images. Verify per CLI (claude-code, codex, copilot, gemini/agy) and add support in each match arm separately, per the CLI cross-check rule. Where a CLI cannot read images, say so in the UI (not silently ignore).
- Attachments are untrusted input: refine runs the plugin's security check (below).

### 7.3 Agent prompts (new builders in `agent/cli_prompts.rs`)

All three spec-stage agents are **read-only** in the repo and run with `cwd` = repo local path. Output uses delimiters the server parses, like today's `---SPEC_START--- / ---SPEC_END---`.

**Read-only is enforced by the CLI, not only by the prompt** *(decided by the user)*. They run in the user's real checkout and read untrusted attachments, so a prompt rule is not enough. Today only claude-code (allowed-tools list) and agy honor `plan_only` (`agent/cli_runner.rs` ~172, ~246); codex always runs with `--sandbox danger-full-access` and copilot with `--yolo`.
- claude-code: keep the read-only allowed-tools list for spec stages.
- agy (gemini): keep the `plan_only` behavior.
- codex: use `--sandbox read-only` for spec stages (verify the flag on the installed version).
- copilot: restrict tools to read-only ones for spec stages (verify the available allow/deny flags).
- Any CLI that cannot be made read-only is **not offered** for specs.
- **MiniMax** (API-based, offered in the New Spec dialog today) has no read-only mode and its `read_file` refuses paths outside the working directory (`agent/tools/read_file.rs` ~46), so it could not read attachments either: **hide it from Specs** in v1. Since a spec's tasks use the spec's agent, MiniMax is also never used for spec tasks.
- Each change goes in that CLI's own match arm, following the CLI cross-check rule in `CLAUDE.md`. Implement runs (spec tasks, final verification, request changes) keep today's write-capable flags.

- **Refine** (adapted from plugin `commands/refine.md`):
  - Read the user text and every attachment; explore the repo as the existing architecture (brownfield: the repo's stack and patterns are non-negotiable; a request that contradicts them is "ambiguous" and must be asked).
  - **Security check first**: instruction injection, exposed secrets, suspicious dependencies/URLs. Report findings to the user; never treat flagged content as requirements; never copy a secret into the brief.
  - HTML attachments: extract effective values (colors, type, spacing, layout, states), never class names.
  - Classify the six categories (problem, user, done criteria, out of scope, technical constraints, UI/flow) as clear / ambiguous / missing, plus the feature-type checklists (metrics, forms, lists, auth, integrations).
  - Ask **one** concrete question per turn; output the question and the updated category state.
  - When all six are clear, output the full brief between brief delimiters. Never make business decisions; no placeholders.
  - Multi-turn uses the existing spec feedback/resume mechanism.
- **Generate** (adapted from `commands/generate.md`, step 3):
  - Input: confirmed brief + repo (+ previous spec and the user's adjustment message on re-runs).
  - Output 1, spec document: numbered user stories with Given/When/Then; `## Out of scope (v1)` copying every out-of-scope item from the brief with its reason; approach; `## Project commands` with exact `install`, `test`, `lint`, `build` commands or `N/A — reason`, taken from the repo.
  - Output 2, task list JSON: up to 40 vertical tracer-bullet tasks, each crossing the layers it needs; no function/variable names; each references a user story or none; `touches` mandatory (repo-relative paths, `/`, no globs); T001 validates the existing environment.
  - Size limits from the plugin (spec ≤ 80 lines) as guidance.
- **Validate** (adapted from `commands/validate.md`):
  - For each verifiable requirement in the brief: covered by a story/criterion? implemented by a task? Any task implementing something out of scope? Every task has `touches`?
  - Output JSON: coverage %, gaps list (`V001…`, kind, artifact to fix, concrete description). The gap count must equal the number of gap lines; the server rejects a malformed result as a failed run.
  - Never edits anything; recommendations only.
- **Implement task** (new; per spec task):
  - Input: brief, spec document, this task (title, description, story, touches), the list of tasks already done with their commit SHAs, project commands.
  - Rules: Red → Green → Refactor; run the affected tests; implement only this task; nothing from out of scope; **do not run git** (the server commits); if the task needs files outside `touches`, it may proceed but must say so in its final report *(touches is informative)*.

### 7.4 Implement chain (server-driven)

**Precheck** (on "Send to Tasks", on retry, and before "request changes" on the spec PR card):
1. Repo local path exists.
2. `git status --porcelain` is empty, including untracked files. Otherwise refuse and return the file list.
3. No other spec chain is running for this repository (DB state + in-memory lock).
4. Base branch resolved (the repo's target branch, as today's tasks resolve it).

**Start**: record `base_branch` and `base_commit`; create and switch to `spec/<slug>-<short-id>` from the base, in the user's checkout. The checkout stays on that branch at the end.

**Branch control** *(assistant's call, from the builder check)*:
- The server runs `git switch` in the checkout **only once per spec: at chain start** (to create the spec branch). It never switches branches for any later action.
- Before **every** later action on a spec (each task, retry, request changes, approve/push, resolve conflicts, diff), the server verifies that `HEAD` is the spec branch **and** the tree is clean. If the checkout is on another branch, it refuses and tells the user which branch to switch to. The check between tasks therefore covers both a dirty tree and a branch switch.
- Push and PR creation use the spec branch **by name** (`push origin spec/…`), never "the current branch". Today `push_and_create_pr` reads the current branch (`routes/tasks.rs` ~779) and merges `origin/<target>` into it; for `spec_pr` it must use the stored `branch_name` after the HEAD check.
- The diff for spec cards is always computed between commits (`base_commit..spec branch`, or the task's own commit), never from the live working tree, so the user's own edits never show as the agent's work.
- The repository lock covers only the time an agent is running for a spec (chain, retry, request changes). A second spec on the same repo may start its chain while the first spec's PR card is still open; its start switches the checkout to the new spec branch, and the first spec's actions then refuse until the user switches back.

**Task success** *(assistant's call)*: exit code 0 is not enough (an agent that could not get its tests green still exits 0, `cli_runner.rs` ~785). The implement prompt requires a final verdict block the server parses, e.g. `---TASK_RESULT_START--- {"result": "done" | "blocked", "tests": "pass" | "fail" | "n/a", "notes": "…"} ---TASK_RESULT_END---`. The server commits only on `done` with `tests` in `pass` or `n/a`; anything else (or a missing/malformed block) fails the task without committing. The server does not run project commands itself.

**Final verification** *(assistant's call)*: after the last task, one more agent run on the spec branch runs the spec's `test`, `lint` and `build` commands and reports with the same verdict format. The spec PR card is created either way; a failed verification shows as a red warning on the card (the user can request changes from there), mirroring the plugin's rule that implement is not "complete" with failing checks.

**Files outside `touches`** *(assistant's call)*: when committing a task, the server compares the changed files with the task's `touches`. Extra files are allowed (touches is informative) but are listed on the task card ("also changed: …") so edits the user made during the run, or agent overreach, are visible before the PR.

**Per task, in `spec_order`:**
1. Before starting: the tree must be clean (it is, after the previous commit). If not, the user edited the repo: stop the chain, mark the task failed with that reason, change nothing.
2. Run the implement agent with `cwd` = checkout (spec tasks skip the plan phase; the builder decides how, given today's planning → coding statuses).
3. On success: the server commits all changes with message `T00N · <title>` (the tree was clean before this task, so every change belongs to it), stores `commit_sha`, marks the task done, starts the next.
4. On failure or cancel: the task goes to Failed (or Canceled); the chain stops; remaining tasks stay in To Do; **nothing is reverted** (partial changes stay uncommitted for the user to inspect). Retry: user cleans or keeps the partial changes (*builder: retry continues on top of whatever is in the tree only if the user chose so; default is to require a clean tree via the precheck*), then the chain resumes from the failed task.
5. **Retry with a note** *(decided by the user)*: Retry accepts an optional note from the user that is added to the implement prompt for that task ("what to do differently"). This is the only recovery path in v1: no skipping a task, no stopping and opening the PR with the commits made so far, no sending the spec back to Generate. A task the agent cannot finish after retries stays Failed; the user can cancel the remaining chain.

**After the last task**: create the **spec PR** task (`kind = spec_pr`, status `awaiting_review`) whose workspace is the checkout on the spec branch and whose diff is `base_commit..HEAD` (reuse the existing changes/diff endpoint with `base_commit`).
- **Request changes**: precheck, then an agent runs on the spec branch in the checkout with the feedback; the server commits the result (`Review changes: …`).
- **Approve**: push the spec branch and create the PR, reusing `push_and_create_pr`. Because everything is committed, its "commit uncommitted changes" step must, for `spec_pr`, **refuse if the tree is dirty** instead of running `git add -A`.
- **PR merged** → spec PR task done, spec stage `closed`.

**Server restart mid-chain**: the running task is marked failed (like `reset_interrupted_specs`), the chain is stopped, the lock released.

**Existing code that assumes an isolated worktree and must be adapted for checkout mode:**
- `git_service.rs` `commit_changes` runs `git add -A` (used by `push_and_create_pr`, `routes/tasks.rs` ~679).
- `routes/tasks.rs` `resolve_conflicts` runs `git add .` (~1867): for `spec_pr`, stage only the conflicted files.
- `delete_task` only removes the task's worktree: spec tasks have none, which is safe, but deleting a spec task or the spec while its chain runs must be blocked.
- Task execution today always calls `setup_worktree` (`resolve_workspace`, ~1959–1990): spec tasks and the spec PR task must resolve to the checkout instead.
- No `reset`, `clean` or `checkout -- .` remains in the server today; keep it that way.

### 7.5 UI: Specs section (master-detail)

Replaces the spec board (Draft / Ready / Result columns) and the spec drawer. `/specs` and `/specs/:specId` render the same screen; the route selects the spec.

- **Left list** (selected repo's specs): title; stage + short state ("💬 asking you something", "⏳ breaking into tasks", "⚠️ 2 gaps"); a three-segment progress bar (refine / generate / validate) colored done / running / warning. A separate group **"Sent to Tasks"** shows chain progress ("3 of 5") or the PR ("PR #42"). Collapses on narrow screens.
- **Right panel**: title; stepper **Refine → Generate → Validate → Send to Tasks** (this is the plugin's `status`: current step and the one next action); content by stage:
  - **Refine**: chat (existing `SpecChat`) + "Brief" checklist of the six categories with their state + attachments (list, add) + confirm-brief action once complete; brief viewable/editable.
  - **Generate**: live logs while running; result: spec document (existing Markdown rendering) and the ordered task list (title, story, touches count).
  - **Validate**: coverage, gaps list, actions "Adjust in chat" and "Send anyway"; with 0 gaps, "Send to Tasks".
  - **Sent / Closed**: chain progress per task, link to the tasks and to the spec PR card, PR link.
- **New spec** dialog: adds file attachments.
- Agent/model/effort selection per spec stays as today and is used by all of the spec's runs, including its tasks.

### 7.6 UI: Tasks section

Columns unchanged (To Do · In Progress · In Review · Done · Failed · Canceled).

- **Spec task cards**: tag with the spec name and "n/m"; flow To Do → In Progress → Done (commit made) or Failed; show the commit SHA when done; **not draggable** (the chain owns the order). Their drawer shows logs and that task's own commit diff.
- **Spec PR card**: appears in In Review when the last task finishes; tag "Spec"; shows tasks/commits count and branch; its drawer is the existing task drawer: full branch diff, request changes, create PR.
- **Banner** while a chain runs for the selected repo: "Running in your checkout · branch `spec/…` · don't edit this repo until it finishes".

### 7.7 Status (deterministic)

The stepper and list badges derive from `stage`, run state, `brief_state`, `validation`, `override` and the spec's task rows. No agent "status" command. Inconsistent states (e.g. stage `sent` without task rows) are shown as an error state with the reason, not inferred.

## 8. Testing expectations

- Rust unit tests: new prompt builders; delimiter/JSON parsers (including malformed validate output); stage transitions; precheck (dirty tree, untracked files, lock held).
- Chain tests run git **only in a throwaway repo under a temp dir** (AGENTS.md rule 2), never this checkout; the agent run is stubbed.
- Frontend tests (Vitest): master-detail selection and routing, stepper states per stage, gaps actions, spec task card tags and non-draggable behavior, spec PR card.

## 9. Proposed build order

Each phase is shippable on its own.

1. **Input + Refine + Specs screen**: migrations (stage, brief, attachments), multipart upload, New Spec dialog with files, master-detail Specs UI with stepper, refine agent (prompt, parsing, chat loop, brief confirmation), read-only enforcement per CLI for spec stages and hiding MiniMax from Specs, legacy data mapping.
2. **Generate + Validate**: prompts and parsers, task list and validation storage, Generate/Validate panels, adjust-in-chat loop, override.
3. **Implement**: task `kind`/order/commit fields, precheck and lock, chain orchestration in the checkout, per-task commits, spec PR card reusing review/PR flow, adaptations in §7.4, Tasks UI (tags, no drag, banner).

## 10. Left to the builder

Exact column/field/endpoint/SSE-event names; how spec tasks skip the plan phase; base branch resolution details; how each CLI reads attachments and images; upload size enforcement; narrow-screen behavior of the list; whether `SpecStatus` is replaced or kept as run state.

## 11. Calls made by the assistant (for the user to check)

1. The current spec flow is replaced; legacy specs map to `sent` (have a task) or `refine`.
2. `touches` is informative, not enforced.
3. Generated tasks are not hand-editable in v1; adjust through chat. Spec text stays editable.
4. No `constitution.md` / `plan.md`; project commands live in the spec document.
5. Artifacts stored in the database, not the repo.
6. Server-driven chain, one agent run per task.
7. Generate starts when the brief is confirmed; validate runs automatically after generate.
8. Attachment types and the ~10 MB limit.
9. After a failure, retry requires a clean tree by default.
10. Branch control: one `git switch` per spec (at chain start); every later action verifies HEAD = spec branch and a clean tree, refusing otherwise; push by branch name; diffs between commits only; repo lock only while an agent runs.
11. Task success = parsed verdict `done` + tests `pass`/`n/a`; the server never runs project commands itself.
12. Final verification run after the last task; its failure warns on the spec PR card instead of blocking it.
13. Edits made during a run are an accepted, warned cost; files outside `touches` are listed on the task card.

Decided by the user after the builder check: failure recovery is **retry with a note** only (§7.4 step 5); spec stages are **read-only enforced per CLI**, CLIs that can't comply are not offered, and **MiniMax is hidden from Specs** (§7.3).
