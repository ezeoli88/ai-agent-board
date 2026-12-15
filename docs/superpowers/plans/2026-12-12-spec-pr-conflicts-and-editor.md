# Spec cards: open in VS Code and resolve merge conflicts

**Goal:** bring back, for spec cards, two things standard tasks have: opening the code in VS Code, and finding and resolving conflicts with the base branch before the PR is created.

**Replaces** call 1 of `2026-12-11-sdd-phase-3-implement.md` ("Create PR does not merge; `resolve_conflicts` and `open_editor` refuse spec cards"), and goes back to §7.4 of `../specs/2026-12-11-sdd-spec-flow-design.md`. Approved by the user on 2026-12-12 ("Sí, ambos").

## Behaviour

### Open in VS Code
- Spec cards that are not `draft`, and the diff page, get an **Open in VS Code** button.
- A spec card opens the repository's checkout, on whatever branch it is. A standard task opens its worktree.
- It only opens a window: no git command runs.

### Conflicts on the spec PR card
1. **Create PR looks for conflicts first, without touching the checkout.** It fetches the base branch (`origin/<base>`) and runs `git merge-tree --write-tree`, which merges in memory.
   - No conflicts: push and open the PR, as today. Nothing is merged locally.
   - Conflicts: nothing is pushed, the card goes to `merge_conflicts` with the list of files. It stays in the In Review column.
   - The check can't run (fetch fails, git older than 2.38): a warning in the card's log, and Create PR goes on as today.
2. **Resolve in VS Code** starts the merge in the checkout (`git merge --no-commit`) and opens VS Code. Clicked again while the merge is in progress, it only opens VS Code.
3. **Conflicts resolved** commits the merge and goes on to create the PR. It also accepts a merge the user already committed in VS Code.
4. **Back to review** leaves the conflict state, so the user can ask for changes in the chat. Refused while a merge is in progress.

### What protects the checkout
- The merge starts only on the user's click, on the spec branch, at the card's commit, with a clean tree and no chain running.
- **Ignored files:** `git merge` silently overwrites an ignored file when the base branch adds one at the same path (checked with git 2.50; `--no-overwrite-ignore` does not stop it). The server refuses to start the merge and lists those files.
- **The server never drops a merge.** No `merge --abort`, `reset`, `checkout`, `restore`, `clean` or `stash`. To give up a merge, the user runs `git merge --abort`; the refusals say so.
- Only files of the merge are committed: conflicted files without markers are staged by the server, anything else must already be staged. Unstaged or untracked files are listed and refused.
- A conflict git marks with no markers (deleted on one side, binary) is never guessed: the user must stage it.

## Contract

| Endpoint | Success (200) | Refusals |
|---|---|---|
| `POST /tasks/:id/open-editor` | `{opened: true, path}` | 400 no worktree / no checkout / `code` not found |
| `POST /tasks/:id/approve` (spec PR) | `{status: "approved", pr_url}` or `{status: "merge_conflicts", conflict_files, message}` | as today |
| `POST /tasks/:id/start-merge` (spec PR) | `{opened, path, conflict_files}`; `opened: false` when the merge started but VS Code could not be opened | 409 `CHAIN_RUNNING`, `WRONG_BRANCH`, `HEAD_MOVED`, `DIRTY_TREE`, `IGNORED_FILES` |
| `POST /tasks/:id/resolve-conflicts` (spec PR) | same body as `approve` | 409 `CHAIN_RUNNING`, `WRONG_BRANCH`, `HEAD_MOVED`, `CONFLICTS_LEFT`, `UNSTAGED_FILES`; 409 with no code when nothing was merged |
| `POST /tasks/:id/back-to-review` (spec PR) | `{status: "awaiting_review"}` | 409 `MERGE_IN_PROGRESS` |

409s with a code use `AppError::Precondition`: `{error, message, code, details: [{field: "files", message: <path>}]}`.

Spec PR card states: `awaiting_review` → `approved` → `pr_created` | `merge_conflicts` | `awaiting_review` (error). `merge_conflicts` → `approved` (Conflicts resolved) | `awaiting_review` (Back to review).

## Task 1: git helpers (`services/checkout_git.rs`)

Every command goes through `git_command`. Update the module's allow-list doc: merging is now allowed, only through `start_merge`; discarding still is not.

- `fetch_branch(repo, branch)`: `fetch --no-tags --no-write-fetch-head --no-recurse-submodules --no-auto-maintenance origin +refs/heads/<b>:refs/remotes/origin/<b>`, with a time limit (2 minutes). Share the process handling of `push_branch_within` (pipes read while git runs, tree killed on timeout) instead of copying it.
- `remote_tip(repo, branch) -> Option<String>`: the sha of `refs/remotes/origin/<branch>`.
- `preview_merge(repo, ours, theirs) -> MergePreview { clean, tree, conflicts }` (git can find conflicts and name no file, so `clean` decides, not an empty list): `merge-tree --write-tree --name-only --no-messages -z`. Exit 0 clean, 1 conflicts, anything else an error. The output is the tree id, then the conflicted paths, NUL separated.
- `ignored_in_the_way(repo, tree) -> Vec<String>`: paths `diff --name-only -z --no-renames --diff-filter=A HEAD <tree>` adds that already exist on disk (`symlink_metadata`).
- `merge_head(repo) -> Option<String>`: `rev-parse -q --verify MERGE_HEAD`.
- `start_merge(repo, theirs)`: `merge --no-commit --no-ff --no-autostash <sha>`. Succeeds when `MERGE_HEAD` is `theirs` afterwards, whatever the exit code; otherwise git's reason.
- `merge_leftovers(repo, conflicted) -> MergeLeftovers { conflicts, unstaged, to_stage }` from `status --porcelain=v1 -z --untracked-files=all` plus the files on disk:
  - `UU` / `AA`: `to_stage` when git had left markers in the file and none are left; else `conflicts` (with the `-merge` attribute, or a binary on one side, git keeps our version with no markers: staging it would drop the base's changes);
  - `DD`, `AU`, `UD`, `UA`, `DU`: `conflicts`;
  - already staged files of `conflicted` that still have markers: `conflicts`;
  - any other entry with a worktree change, and untracked files: `unstaged`.
- `commit_merge(repo, branch, expected_head, merge_head, to_stage, message)`: `add -- <to_stage>`, then the same guarded commit as `commit_all` (same identity, guard, `-a`, without `add -A` or `--allow-empty`). Returns the sha of the commit whose parents are exactly `expected_head` and `merge_head`. When git fails, its reason, with nothing lost.
- `is_ancestor(repo, a, b)` and `merge_base(repo, a, b)`: `merge-base --is-ancestor` / `merge-base`.

Tests only in `TestRepo`s: each helper, plus conflicts of every kind (content, both added, delete/modify both ways, binary), CRLF files, a path with spaces and non-ASCII characters, the ignored file case, a merge the user committed, a hook that fails, `HEAD` moved during the commit, and that `preview_merge` and `fetch_branch` leave `status`, `HEAD` and the files as they were.

## Task 2: states and routes

- **Guard** (`guard_spec_task`): new `TaskAction::OpenEditor`, allowed on both spec kinds unless `draft`. `ResolveConflicts` (start-merge, resolve-conflicts, back-to-review): refused on `spec_task`, allowed on `spec_pr` only in `merge_conflicts`.
- **Editor:** one helper resolves the folder (worktree or checkout), one launches. On Windows launch `code.cmd` directly with the path as an argument (no `cmd /C`), so a missing `code` is an error and not a false success. Tests never launch it.
- **`spec_chain_service`:**
  - `record_pr_conflicts`: `approved` → `merge_conflicts`, with `conflict_files` and the error;
  - `begin_conflict_resolution`: `merge_conflicts` → `approved`, keeping `conflict_files`, refused while another chain runs;
  - `record_pr_merge`: on the `approved` card: `commit_sha`, `changes_data`, `conflict_files = NULL`, and `base_commit` on the card and its spec, in one transaction;
  - `back_to_review`: `merge_conflicts` → `awaiting_review`, clearing `conflict_files` and the error;
  - `reset_interrupted_chains`: an `approved` card that still has `conflict_files` goes back to `merge_conflicts`, not to review: its merge may be half committed.
- **New diff base:** after a merge the branch contains the base's commits, and `base_commit..tip` would show them as the spec's. The new `base_commit` is `merge_base(tip, origin/<base>)`, adopted only when the old one is its ancestor.
- **`create_spec_pr`:** provider and token first (as today), then fetch and preview, then push. `create_claimed_pr` and `settle_pr_creation` learn the conflict outcome.
- **`resolve-conflicts` on a spec PR:** check everything first, changing nothing; then claim, commit, record and create the PR in the same detached task (a dropped request must still settle the card). Cases:
  - merge in progress at the card's commit: leftovers refused, else commit;
  - no merge in progress, `HEAD` moved on from the card's commit (it is an ancestor) and the tree is clean: the user committed it, record it;
  - no merge in progress, `HEAD` at the card's commit: 409, nothing was merged.
  - A commit that fails returns the card to `merge_conflicts` with the reason. After it is recorded, a failure returns it to `awaiting_review`.
  - Create PR looks for conflicts again, so a base that moved meanwhile sends the card back to `merge_conflicts`.
- The standard task's behaviour does not change, except that `open-editor` no longer requires `merge_conflicts`.

## Task 3: dashboard

- `useOpenEditor`: neutral English copy (it may open a checkout). New hooks for start-merge and back-to-review. Refusals show the message and the first files.
- `approve`: `status: "merge_conflicts"` is not a success toast.
- Spec cards: **Open in VS Code** next to Diff (not in `draft`, and not in `merge_conflicts`, where Resolve does it). Spec PR in `merge_conflicts`: **Resolve in VS Code**, **Conflicts resolved**, **Back to review**.
- `SpecPrDetails` in `merge_conflicts`: "Conflicts with `<base>`", the files, and what each step does, including that the checkout stays mid-merge until it is done and that `git merge --abort` gives it up.
- Diff page: **Open in VS Code** for spec cards (not `draft`) and for standard tasks that keep a worktree.

## Verification

Rust: `cargo test --lib` with its own `CARGO_TARGET_DIR` (the user's server holds `target/debug/agent-board.exe`). Dashboard: the full vitest suite. Then an end-to-end run against a throwaway clone, on another port and data directory, with a local bare repository as `origin`.
