# AGENTS.md

Instructions for every AI coding agent that works in this repository: Codex, Antigravity, Claude Code, Copilot, Gemini and others. Claude Code also reads `CLAUDE.md`, which imports this file.

## Working-Tree Safety (MANDATORY)
On 2026-12-10 an agent wiped all uncommitted work in this checkout, both tracked changes and untracked files. During an end-to-end test it registered this checkout as a repository in a scratch agent-board instance, then called `DELETE /api/tasks/:id` to clean up. For a task without a worktree, `delete_task` (`packages/server-rs/src/routes/tasks.rs`) then ran `git checkout -- .` and `git clean -fd` on the repository path. The server ran the git commands, not the agent, so no command-level guard stopped them.

1. **Back up uncommitted work before anything that can touch the repo.** That includes starting the server, calling app endpoints, and running scripts or tests that call git. This snippet saves tracked changes and untracked files to a ref without touching the working tree or the index:
   ```bash
   idx=$(git rev-parse --git-path index); tmp="$idx.backup"
   cp "$idx" "$tmp" && GIT_INDEX_FILE="$tmp" git add -A
   sha=$(git commit-tree "$(GIT_INDEX_FILE="$tmp" git write-tree)" -p HEAD -m "backup: uncommitted work")
   git update-ref "refs/backup/$(date +%Y%m%d-%H%M%S)" "$sha"; rm -f "$tmp"
   ```
   The same in PowerShell:
   ```powershell
   $idx = git rev-parse --git-path index; $tmp = "$idx.backup"
   Copy-Item $idx $tmp; $env:GIT_INDEX_FILE = $tmp; git add -A; $tree = git write-tree; Remove-Item Env:GIT_INDEX_FILE
   $sha = git commit-tree $tree -p HEAD -m "backup: uncommitted work"
   git update-ref "refs/backup/$(Get-Date -Format yyyyMMdd-HHmmss)" $sha; Remove-Item $tmp
   ```
   To restore, run `git checkout refs/backup/<name> -- .`, then `git reset -q` to unstage; file contents come back, but not which files were staged. To list backups, run `git for-each-ref refs/backup`. Ignored files such as `node_modules`, `target/` and `.env` are not saved.
2. **Never register this checkout, or any repo with real work, in a dev or test instance of agent-board.** Use a separate `AGENT_BOARD_DATA_DIR` and port, and register a throwaway clone in a temp directory outside the repo instead: `git clone C:/ezequiel/dashboard-agentic <temp-dir>/e2e-repo`. A separate database is not enough isolation, because the server runs git and the agent CLIs on every registered repo path.
3. **Read the handler before calling any endpoint that changes state.** That covers delete, cancel, approve, reject, start, feedback and PR creation. Several of them run git commands (`worktree remove --force`, `branch -D`, `switch`, `commit`, `merge`, `push`) or spawn agents in the repo, so an HTTP call can be as destructive as running those commands yourself.
4. **Never clean up test data through the app.** To discard a test instance, stop it and delete its data directory.
5. **Never run destructive git commands on this checkout without the user's explicit approval in chat.** This means `checkout -- .`, `restore`, `clean`, `reset --hard`, `stash drop`/`clear` and `branch -D`.

**Fixed since:** deleting a task no longer runs git in the checkout. It removes only the task's own worktree and branch (commit `cca9e03`). The rules above still apply, because other actions do run git in a registered checkout: the spec implement chain switches branches, commits and merges there, and Merge locally can fast-forward it. The full allow-list is in `packages/server-rs/src/services/checkout_git.rs`.
