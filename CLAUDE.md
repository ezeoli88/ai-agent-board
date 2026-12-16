# dash-agent - Project Instructions for Claude

## Critical Thinking (MANDATORY)
Before implementing any request, you MUST:
- **Evaluate tradeoffs**: Analyze pros/cons of the approach, consider alternatives, and mention what could go wrong.
- **Be critical**: If an idea has flaws, edge cases, or better alternatives, say so directly. Do not just agree and implement blindly.
- **Ask when in doubt**: If requirements are ambiguous or you see potential issues, raise them before writing code. It's better to debate first than to rewrite later.
- **Challenge assumptions**: If the user's approach could cause problems (performance, UX, maintainability), flag it explicitly.

## Working-Tree Safety (MANDATORY)
These rules live in `AGENTS.md`, so every agent (Codex, Antigravity, Claude Code) reads the same text. Follow them before starting the server, calling app endpoints, or running anything that can touch git:

@AGENTS.md

## Project Overview
Dashboard web para gestionar tareas de un agente IA autonomo. Permite crear tareas, monitorear su ejecucion en tiempo real via SSE, enviar feedback al agente, revisar cambios (diff) y aprobar la creacion de PRs.

## Project Structure
```
dash-agent/
├── packages/
│   ├── cli/              # npx agent-board CLI wrapper
│   ├── dashboard/        # Vite + React SPA frontend
│   ├── server-rs/        # Rust + Axum backend API
│   └── shared/           # Shared types and schemas
├── package.json          # Root workspace
└── CLAUDE.md
```

### CLI Integration Cross-Check (MANDATORY)
When modifying CLI-specific code in `packages/server-rs/src/agent/cli_runner.rs` or `packages/server-rs/src/services/agent_detection_service.rs`, you MUST verify that changes for one CLI type do NOT affect others. The system supports multiple CLI agents (claude-code, codex, copilot, gemini), each with:
- **Independent command building** in `build_cli_command()` (separate match arm per agent)
- **Independent output parsing** in `parse_output_line()` (separate parser per agent)
- **Independent model lists** in `agent_detection_service.rs`

After any CLI-specific change:
1. Verify the modified match arm is self-contained (no shared variables/constants affected)
2. Confirm other CLI match arms remain untouched
3. Check that output parser routing in `parse_output_line()` correctly maps each agent type

## Local Binary Testing (Rust Server)

After implementing a feature in `packages/server-rs/`, follow these steps to test it locally:

1. **Build** the release binary:
   ```bash
   cd packages/server-rs && cargo build --release
   ```
2. **Kill** any running instance:
   ```bash
   tasklist | grep -i agent-board
   taskkill //PID {PID} //F
   ```
3. **Copy** the binary to the local alias path:
   ```bash
   cp packages/server-rs/target/release/agent-board.exe dist/local/agent-board.exe
   ```
4. **Start** the server:
   ```bash
   ai-agent-board
   ```

The bash alias is defined in `~/.bashrc`:
```bash
ai-agent-board() { __BIN_MODE__=1 /c/ezequiel/dashboard-agentic/dist/local/agent-board.exe "$@"; }
```

This instance uses the user's real database and real registered repositories. Before you exercise task actions on it, follow **Working-Tree Safety**: back up first, and never act on a task whose repository is a checkout with uncommitted work.

## Release & Publishing Pipeline

### Overview
Releases are automated via GitHub Actions (`.github/workflows/release.yml`). Pushing a semver tag triggers:
1. **build** - Compiles 4 platform binaries, bundles frontend assets + sql-wasm.wasm, creates ZIPs
2. **github-release** - Generates manifest.json with SHA256 checksums and publishes a GitHub release for the tag with the 4 ZIPs + manifest. `npx ai-agent-board` downloads the binaries from there
3. **publish-npm** - Copies the root `README.md` into `packages/cli` (the README npm shows, kept nowhere else) and publishes `ai-agent-board` to npm via trusted publishing (OIDC, no token needed). A README change reaches npmjs.com only with the next release

### How to Release
When the user asks to release or deploy to npm, follow these steps:

1. **Bump version** in `packages/cli/package.json` (this is the npm package version)
2. **Commit** the version bump
3. **Tag and push:**
   ```bash
   git tag v{VERSION}
   git push origin main --tags
   ```
4. **Monitor** the workflow:
   ```bash
   gh run list -w release.yml --limit 3
   gh run view {RUN_ID}           # check status
   gh run view {RUN_ID} --log-failed  # if something fails
   ```
5. **Verify** after all 3 jobs pass:
   ```bash
   npx ai-agent-board@latest
   ```

### Version Bumping Rules
- `packages/cli/package.json` version = release version (this is what npm publishes)
- Tag must match: `v{version}` (e.g., `v0.2.0`)
- Root `package.json` version is informational only (monorepo version)

### If a Release Fails
- **build fails**: Check compilation errors, fix, commit, delete tag, re-tag and push
- **github-release fails**: Re-run it with `gh run rerun {RUN_ID} --failed`; it is safe when the release already exists. The ZIPs passed between jobs are kept for 1 day: after that, re-run everything with `gh run rerun {RUN_ID}`
- **publish-npm fails**:
  - "already published": Version was already published - bump version and re-release
  - Authentication errors (ENEEDAUTH, 401, 403, or a 404 on publish): check the trusted publisher at npmjs.com/package/ai-agent-board/access. It must be GitHub Actions, user `ezeoli88`, repository `ai-agent-board`, workflow `release.yml`, no environment, with direct `npm publish` allowed. npm doesn't validate it when saving, and renaming the repo or the workflow file breaks it. A new publisher expires if it doesn't publish successfully within 2 days, and an existing one can't be edited: delete it and create it again. Then re-run only the failed job with `gh run rerun {RUN_ID} --failed`

### Deleting and Re-creating a Tag
If you need to re-release the same version (e.g., after fixing a build issue). Deleting the tag turns its GitHub release into a draft, so `npx` installs of that version fail until the new tag's workflow publishes it again:
```bash
git push origin --delete v{VERSION}   # delete remote tag
git tag -d v{VERSION}                 # delete local tag
# ... fix and commit ...
git tag v{VERSION}                    # re-create tag
git push origin main --tags           # push
```