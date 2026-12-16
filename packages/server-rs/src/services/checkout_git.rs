//! Git commands the server runs in a user's own checkout (the implement chain).
//!
//! This module, with [`super::checkout_merge`] and [`super::local_merge`], which
//! run git only through it, is the only place the server runs git against a
//! checkout. It is deliberately a short allow-list, for all three:
//!
//! - `status --porcelain=v1 -z --untracked-files=all`
//! - the same with `--untracked-files=no --ignore-submodules=dirty`
//! - `ls-files -v -z`, and `update-index --really-refresh` on a copy of the
//!   index, never on the checkout's own
//! - `symbolic-ref --short -q HEAD`
//! - `rev-parse`
//! - `show-ref --verify --quiet`
//! - `switch -c <branch> <sha>`
//! - `add -A` (only when committing a task run)
//! - `add --ignore-removal --pathspec-from-file=-` with `--literal-pathspecs`
//!   (only the resolved files of a merge, when committing it)
//! - `commit -a --no-status --cleanup=whitespace -e -m <message>`, with
//!   `--allow-empty` unless it concludes a merge, and with the author, the
//!   committer and a guard ([`COMMIT_GUARD`]) as the editor set in its
//!   environment. The guard itself runs only `symbolic-ref -q HEAD` and
//!   `rev-parse -q --verify`
//! - `cat-file commit <sha>`
//! - `diff`, `show`, `merge-base`
//! - `remote get-url origin`
//! - `push origin refs/heads/<branch>:refs/heads/<branch>`
//! - `fetch origin +refs/heads/<branch>:refs/remotes/origin/<branch>`, writing
//!   only that ref
//! - `merge-tree --write-tree`, which merges in memory
//! - `merge --no-commit --no-ff --no-autostash <sha>`, only through
//!   [`super::checkout_merge::start_merge`], which the user asks for
//! - for Merge locally ([`super::local_merge`]), which the user asks for:
//!   `version`; `worktree list --porcelain -z`; `fetch --no-tags
//!   --no-write-fetch-head --no-recurse-submodules --no-auto-maintenance
//!   <task worktree> refs/heads/<branch>`, which writes objects and no ref;
//!   `commit-tree`, which writes a commit object and moves nothing;
//!   `update-ref -m <reason> refs/heads/<branch> <new> <old>`, only for a
//!   branch no working tree has checked out, and only from `<old>`; and
//!   `merge --ff-only --no-autostash <sha>`, only in a working tree with no
//!   change to a tracked file
//!
//! Nothing here may discard, revert, stash, rebase or delete anything in a
//! checkout, or change its configuration or remotes. That includes a merge in
//! progress: only the user gives it up (`git merge --abort`). Every command
//! goes through [`git_command`]. In test builds that function panics unless the
//! repository is a throwaway repo under `std::env::temp_dir()`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

#[cfg(windows)]
use crate::agent::cli_runner::kill_process_tree;
use crate::error::AppError;

/// The checkout is on another branch, or on a detached HEAD.
pub(crate) const WRONG_BRANCH: &str = "WRONG_BRANCH";
/// The branch tip is not the commit agent-board expects.
pub(crate) const HEAD_MOVED: &str = "HEAD_MOVED";
/// The checkout has uncommitted changes.
pub(crate) const DIRTY_TREE: &str = "DIRTY_TREE";

/// A merge is in progress in the checkout.
pub(crate) const MERGE_IN_PROGRESS: &str = "MERGE_IN_PROGRESS";

/// Who the server's commits are by: their author and committer name.
pub(super) const COMMIT_NAME: &str = "Agent Board";
pub(super) const AUTHOR_EMAIL: &str = "agent@agent-board.local";
/// Only the server commits with this email, which is how its commits are told
/// from others ([`unrecorded_commit`]). The author's would not do: standard
/// tasks write it to a repository's config, so the user's and the agent's own
/// commits can have it.
pub(super) const COMMITTER_EMAIL: &str = "chain@agent-board.local";

/// The "editor" of the server's commits: it edits nothing and fails unless
/// `HEAD` is still [`GUARD_REF`] at [`GUARD_PARENT`]. Git runs it through the
/// shell with the index lock held, after the `pre-commit` hook and before the
/// commit exists, and gives up the commit when it fails. Git appends the
/// message file's path, which the last command (`:`) ignores.
///
/// A constant: what it compares with comes only from the environment.
const COMMIT_GUARD: &str = r#"test "$(git symbolic-ref -q HEAD)" = "$AGENT_BOARD_COMMIT_REF" && test "$(git rev-parse -q --verify HEAD)" = "$AGENT_BOARD_COMMIT_PARENT" && :"#;
/// The full ref [`COMMIT_GUARD`] requires `HEAD` to be on.
const GUARD_REF: &str = "AGENT_BOARD_COMMIT_REF";
/// The commit [`COMMIT_GUARD`] requires `HEAD` to be at.
const GUARD_PARENT: &str = "AGENT_BOARD_COMMIT_PARENT";
/// Goes before [`COMMIT_GUARD`] when the commit concludes a merge: fails unless
/// that merge is still in progress. Once it isn't (`git merge --quit` and
/// `git checkout -b` end it and keep its files), git would commit the same
/// files with one parent.
const MERGE_GUARD: &str = r#"test "$(git rev-parse -q --verify MERGE_HEAD)" = "$AGENT_BOARD_COMMIT_MERGE""#;
/// The commit [`MERGE_GUARD`] requires to be the one being merged.
const GUARD_MERGE: &str = "AGENT_BOARD_COMMIT_MERGE";
/// Goes before [`COMMIT_GUARD`] in any other commit: fails when a merge is in
/// progress, which that commit would conclude.
const NO_MERGE_GUARD: &str = r#"test -z "$(git rev-parse -q --verify MERGE_HEAD)""#;

/// How long a push may take: enough for a `pre-push` hook that runs the whole
/// test suite, but a prompt nobody sees must not hold the PR card forever.
const PUSH_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// How long a fetch may take. It only looks for conflicts before a PR, which
/// can go on without it.
const FETCH_TIMEOUT: Duration = Duration::from_secs(2 * 60);
/// How long after git exits its output is still read: a process one of its
/// hooks left running can hold it open for as long as it lives.
const OUTPUT_GRACE: Duration = Duration::from_secs(3);

/// Same per-file content limit as `agent_service::get_changed_file_list`.
const MAX_CONTENT_SIZE: usize = 500_000;

/// Environment variables that would point git at another repository, index or
/// commit identity than the ones this module means. They are removed from every
/// command so `repo` alone decides where git runs.
const SCRUBBED_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_AUTHOR_NAME",
    "GIT_AUTHOR_EMAIL",
    "GIT_AUTHOR_DATE",
    "GIT_COMMITTER_NAME",
    "GIT_COMMITTER_EMAIL",
    "GIT_COMMITTER_DATE",
];

// ---------------------------------------------------------------------------
// The single git runner
// ---------------------------------------------------------------------------

/// Builds the git command for `args` in `repo`. Every git process this module
/// (and its test helpers) starts is built here.
///
/// In test builds it first asserts that `repo` is a throwaway repo under
/// `std::env::temp_dir()`, so a wrong path panics before any git process starts.
pub(super) fn git_command(repo: &Path, args: &[&str]) -> std::process::Command {
    #[cfg(test)]
    assert_test_repo_path(repo, args);

    let mut cmd = std::process::Command::new("git");
    cmd.args(args)
        .current_dir(repo)
        .stdin(Stdio::null())
        .env("GIT_TERMINAL_PROMPT", "0")
        // Read-only commands (status) must not take the index lock the user's
        // own git commands need.
        .env("GIT_OPTIONAL_LOCKS", "0");
    for var in SCRUBBED_ENV {
        cmd.env_remove(var);
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    cmd
}

/// Test builds only: panics unless `repo` resolves to a directory strictly
/// under the resolved `std::env::temp_dir()`. Apart from `init`, it must also
/// be in a repository whose root is there too, so git cannot walk up into
/// another one.
#[cfg(test)]
fn assert_test_repo_path(repo: &Path, args: &[&str]) {
    let temp = std::fs::canonicalize(std::env::temp_dir())
        .expect("checkout_git test guard: cannot resolve std::env::temp_dir()");
    let resolved = std::fs::canonicalize(repo).unwrap_or_else(|e| {
        panic!(
            "checkout_git test guard: refusing to run git in {} ({e}); tests may only use repos under {}",
            repo.display(),
            temp.display()
        )
    });
    assert!(
        resolved != temp && resolved.starts_with(&temp),
        "checkout_git test guard: refusing to run git in {} (outside {})",
        resolved.display(),
        temp.display()
    );
    if args.first() != Some(&"init") {
        assert!(
            resolved.ancestors().take_while(|dir| *dir != temp).any(|dir| dir.join(".git").exists()),
            "checkout_git test guard: refusing to run git in {}: not in a test repository",
            resolved.display()
        );
    }
}

/// Raw result of one git command. `stdout` is kept untrimmed: porcelain
/// output starts with significant spaces, and file contents must stay exact.
pub(super) struct GitOutput {
    pub(super) code: Option<i32>,
    pub(super) stdout: Vec<u8>,
    stderr: String,
}

impl GitOutput {
    pub(super) fn ok(&self) -> bool {
        self.code == Some(0)
    }

    /// Stdout as one trimmed line (shas, branch names, urls).
    pub(super) fn line(&self) -> String {
        String::from_utf8_lossy(&self.stdout).trim().to_string()
    }

    /// Stderr, else stdout, else the exit code. The only way git's own words
    /// leave this module, so without the credentials of the urls in them.
    fn reason(&self) -> String {
        if !self.stderr.is_empty() {
            return without_credentials(&self.stderr);
        }
        let stdout = self.line();
        if !stdout.is_empty() {
            return without_credentials(&stdout);
        }
        match self.code {
            Some(code) => format!("git exited with code {code}"),
            None => "git was terminated".to_string(),
        }
    }

    pub(super) fn failure(&self, what: &str) -> AppError {
        AppError::Internal(anyhow::anyhow!("{what}: {}", self.reason()))
    }
}

impl From<std::process::Output> for GitOutput {
    fn from(output: std::process::Output) -> Self {
        Self {
            code: output.status.code(),
            stdout: output.stdout,
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        }
    }
}

/// `text` without the credentials of any url in it (`https://<token>@host`).
fn without_credentials(text: &str) -> String {
    // Up to the last `@` before the path: a password can have one.
    let credentials = regex_lite::Regex::new(r#"://[^\s/?\#'"]+@"#).expect("a valid pattern");
    credentials.replace_all(text, "://").into_owned()
}

/// Git could not be started (or its output not read).
fn run_error(what: &str, e: std::io::Error) -> AppError {
    AppError::Internal(anyhow::anyhow!("Failed to run git {what}: {e}"))
}

pub(super) async fn run_git(repo: &Path, args: &[&str]) -> Result<GitOutput, AppError> {
    run_command(git_command(repo, args), args.first().copied().unwrap_or_default(), None).await
}

/// Runs a [`git_command`] for as long as it takes, with `input` on its stdin.
/// `what` names it if it can't be started.
pub(super) async fn run_command(
    command: std::process::Command,
    what: &str,
    input: Option<&[u8]>,
) -> Result<GitOutput, AppError> {
    run_until_exit(command, what, input, None)
        .await?
        .ok_or_else(|| AppError::Internal(anyhow::anyhow!("git {what} was stopped")))
}

/// Runs git and turns a non-zero exit into `Internal("<what>: <reason>")`.
pub(super) async fn run_git_ok(repo: &Path, args: &[&str], what: &str) -> Result<GitOutput, AppError> {
    let output = run_git(repo, args).await?;
    if output.ok() {
        Ok(output)
    } else {
        Err(output.failure(what))
    }
}

/// Runs a git command that talks to `origin` and may never end, such as one
/// that waits for credentials. `None` when it took longer than `limit`: it was
/// stopped.
async fn run_git_within(repo: &Path, args: &[&str], limit: Duration) -> Result<Option<GitOutput>, AppError> {
    let what = args.first().copied().unwrap_or_default();
    run_until_exit(git_command(repo, args), what, None, Some(limit)).await
}

/// Runs a [`git_command`], which is over when git exits, whatever its hooks left
/// running: they can hold its output open for as long as they live. `None` when
/// it took longer than `limit`: it was stopped.
pub(super) async fn run_until_exit(
    command: std::process::Command,
    what: &str,
    input: Option<&[u8]>,
    limit: Option<Duration>,
) -> Result<Option<GitOutput>, AppError> {
    let mut command = tokio::process::Command::from(command);
    if input.is_some() {
        command.stdin(Stdio::piped());
    }
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Any other goes on to its end, even if nobody waits for it: a commit
        // cut half way would leave its lock.
        .kill_on_drop(limit.is_some())
        .spawn()
        .map_err(|e| run_error(what, e))?;
    let (stdin_pipe, stdout_pipe, stderr_pipe) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let (mut stdout, mut stderr, mut written) = (Vec::new(), Vec::new(), Ok(()));

    let exited = {
        let mut talking = std::pin::pin!(async {
            tokio::join!(
                read_into(stdout_pipe, &mut stdout),
                read_into(stderr_pipe, &mut stderr),
                async { written = write_to(stdin_pipe, input.unwrap_or_default()).await },
            );
        });
        let mut all_said = false;
        // Read while git runs, or a full pipe would stop it.
        let exit = async {
            loop {
                tokio::select! {
                    status = child.wait() => return status,
                    _ = &mut talking, if !all_said => all_said = true,
                }
            }
        };
        let exited = match limit {
            Some(limit) => tokio::time::timeout(limit, exit).await.ok(),
            None => Some(exit.await),
        };
        if exited.is_some() && !all_said {
            let _ = tokio::time::timeout(OUTPUT_GRACE, talking).await;
        }
        exited
    };
    let Some(status) = exited else {
        // Windows: git's children (its helpers, hooks, SSH) outlive it unless
        // the whole tree is killed, which needs git still running. It is: it
        // was not waited for (`id` is `None` after that), so its pid can't be
        // another process's. Dropping `child` stops git itself everywhere.
        #[cfg(windows)]
        if let Some(pid) = child.id() {
            let _ = tokio::task::spawn_blocking(move || kill_process_tree(pid)).await;
        }
        return Ok(None);
    };
    let status = status.map_err(|e| run_error(what, e))?;
    let output: GitOutput = std::process::Output { status, stdout, stderr }.into();
    if output.ok() {
        // Otherwise git's own reason says it: it also ends the writing.
        written.map_err(|e| run_error(what, e))?;
    }
    Ok(Some(output))
}

/// Writes `input` to `pipe`, and closes it.
async fn write_to(pipe: Option<impl tokio::io::AsyncWrite + Unpin>, input: &[u8]) -> std::io::Result<()> {
    let Some(mut pipe) = pipe else { return Ok(()) };
    pipe.write_all(input).await?;
    pipe.shutdown().await
}

/// Reads `pipe` into `read` until it closes. Given up half way, `read` has
/// what came until then.
async fn read_into(pipe: Option<impl AsyncRead + Unpin>, read: &mut Vec<u8>) {
    let Some(mut pipe) = pipe else { return };
    while matches!(pipe.read_buf(read).await, Ok(n) if n > 0) {}
}

// ---------------------------------------------------------------------------
// Public helpers
// ---------------------------------------------------------------------------

/// Tracked and untracked paths with uncommitted changes. A rename is listed
/// as its new path.
pub(crate) async fn dirty_files(repo: &Path) -> Result<Vec<String>, AppError> {
    Ok(read_status(repo).await?.into_iter().map(|entry| entry.path).collect())
}

/// What `status` says, and what it keeps quiet about but `commit -a` stages: a
/// submodule at another commit, when the user's config ignores it
/// (`submodule.<name>.ignore` or `diff.ignoreSubmodules`). The rest of that
/// config is respected: changes inside a submodule count unless it ignores them.
pub(super) async fn read_status(repo: &Path) -> Result<Vec<StatusEntry>, AppError> {
    const WHAT: &str = "Could not read the checkout status";
    const STATUS: [&str; 4] = ["status", "--porcelain=v1", "-z", "--untracked-files=all"];
    const MOVED: [&str; 5] = ["status", "--porcelain=v1", "-z", "--untracked-files=no", "--ignore-submodules=dirty"];
    let (told, moved) = tokio::try_join!(run_git_ok(repo, &STATUS, WHAT), run_git_ok(repo, &MOVED, WHAT))?;

    let mut entries = parse_status_entries(&told.stdout)?;
    let places: HashMap<String, usize> =
        entries.iter().enumerate().map(|(place, entry)| (entry.path.clone(), place)).collect();
    for moved in parse_status_entries(&moved.stdout)? {
        match places.get(&moved.path) {
            // Staged, and moved again since.
            Some(place) if entries[*place].code[1] == b' ' => entries[*place].code[1] = moved.code[1],
            Some(_) => {}
            None => entries.push(moved),
        }
    }
    Ok(entries)
}

/// The files with local changes that git was told to take as unchanged
/// (`update-index --assume-unchanged`), deleted ones included. No status shows
/// them, and a merge that git can't start, whatever the reason, replaces them
/// with what is committed. The ones left out of the checkout (`skip-worktree`)
/// are not listed: git never replaces those.
///
/// Only looks: it takes the flags away from a copy of the index.
pub(crate) async fn hidden_edits(repo: &Path) -> Result<Vec<String>, AppError> {
    const WHAT: &str = "Could not look for changes that git does not show";
    let listed = run_git_ok(repo, &["ls-files", "-v", "-z"], WHAT).await?;
    // `<tag> <path>`, the tag in lowercase for an assumed one.
    let assumed: Vec<String> = split_z(&listed.stdout)
        .iter()
        .filter(|entry| entry.starts_with(|tag: char| tag.is_ascii_lowercase()))
        .filter_map(|entry| entry.get(2..).map(str::to_string))
        .collect();
    if assumed.is_empty() {
        return Ok(vec![]);
    }

    let index = run_git_ok(repo, &["rev-parse", "--git-path", "index"], WHAT).await?.line();
    let copy = std::env::temp_dir().join(format!("agent-board-index-{}", uuid::Uuid::new_v4()));
    tokio::fs::copy(repo.join(index), &copy).await.map_err(|e| AppError::Internal(anyhow::anyhow!("{WHAT}: {e}")))?;
    let mut refresh = git_command(repo, &["update-index", "--really-refresh"]);
    refresh.env("GIT_INDEX_FILE", &copy);
    let refreshed = run_command(refresh, "update-index", None).await;
    let _ = tokio::fs::remove_file(&copy).await;

    let output = refreshed?;
    // 1 when there is something to list.
    if !matches!(output.code, Some(0 | 1)) {
        return Err(output.failure(WHAT));
    }
    let changed = format!("\n{}", String::from_utf8_lossy(&output.stdout));
    Ok(assumed.into_iter().filter(|path| changed.contains(&format!("\n{path}: needs update"))).collect())
}

/// The top folder of the checkout that `folder` is in, which is `folder` itself
/// unless the repository was registered by a folder inside it. The paths git
/// gives are relative to the top.
pub(crate) async fn top_level(folder: &Path) -> Result<PathBuf, AppError> {
    let what = "Could not find the top folder of the checkout";
    let output = run_git_ok(folder, &["rev-parse", "--show-prefix", "--show-toplevel"], what).await?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut lines = text.lines();
    Ok(match (lines.next(), lines.next()) {
        // Collected for the system's own separators: git writes `C:/`.
        (Some(prefix), Some(top)) if !prefix.is_empty() => Path::new(top).components().collect(),
        _ => folder.to_path_buf(),
    })
}

/// The current branch, or `None` on a detached HEAD.
pub(crate) async fn current_branch(repo: &Path) -> Result<Option<String>, AppError> {
    let output = run_git(repo, &["symbolic-ref", "--short", "-q", "HEAD"]).await?;
    match output.code {
        Some(0) => Ok(Some(output.line())),
        Some(1) => Ok(None),
        _ => Err(output.failure("Could not read the current branch")),
    }
}

/// The full sha of `HEAD`.
pub(crate) async fn head_sha(repo: &Path) -> Result<String, AppError> {
    commit_sha(repo, "HEAD", "Could not read HEAD").await
}

/// The full sha of the commit the ref `name` is at.
async fn commit_sha(repo: &Path, name: &str, what: &str) -> Result<String, AppError> {
    let output = run_git_ok(repo, &["rev-parse", "--verify", &format!("{name}^{{commit}}")], what).await?;
    Ok(output.line())
}

/// The sha of `refs/heads/<branch>`, else of `refs/remotes/origin/<branch>`.
pub(crate) async fn resolve_base(repo: &Path, branch: &str) -> Result<String, AppError> {
    for full_ref in [
        format!("refs/heads/{branch}"),
        format!("refs/remotes/origin/{branch}"),
    ] {
        if ref_exists(repo, &full_ref).await? {
            return commit_sha(repo, &full_ref, "Could not resolve the base branch").await;
        }
    }
    Err(AppError::Validation(format!(
        "Base branch {branch} not found locally or as origin/{branch}."
    )))
}

/// Whether `refs/heads/<name>` exists.
pub(crate) async fn branch_exists(repo: &Path, name: &str) -> Result<bool, AppError> {
    ref_exists(repo, &format!("refs/heads/{name}")).await
}

/// Whether the exact ref `full_ref` exists (no revision syntax is applied).
async fn ref_exists(repo: &Path, full_ref: &str) -> Result<bool, AppError> {
    let output = run_git(repo, &["show-ref", "--verify", "--quiet", full_ref]).await?;
    match output.code {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(output.failure("Could not read refs")),
    }
}

/// Creates `name` at `base_sha` and switches the checkout to it.
pub(crate) async fn create_branch(repo: &Path, name: &str, base_sha: &str) -> Result<(), AppError> {
    reject_option_like("branch name", name)?;
    reject_option_like("base commit", base_sha)?;
    run_git_ok(
        repo,
        &["switch", "-c", name, base_sha],
        &format!("Could not create branch {name}"),
    )
    .await?;
    Ok(())
}

/// Stages everything and commits it as Agent Board on `branch`, as the child
/// of `expected_head` (empty commits allowed). Returns the new commit's sha.
///
/// The repository's hooks and commit signing run as in any commit, so it can
/// take a while, and the user may use git meanwhile. The commit still lands
/// only where it belongs:
/// - `-a` makes git hold `index.lock` from before the hooks until the branch
///   is updated: a user's `switch`, `commit` or `add` fails with git's own
///   message instead of slipping in;
/// - [`COMMIT_GUARD`] gives up the commit when `HEAD` moved anyway (a hook, a
///   `switch -c`, which takes no lock, or a change before git took the lock).
///   That is refused as [`ensure_on_branch`] says it;
/// - what moves `HEAD` after the guard (during a `commit-msg` hook or the
///   signing) can't be stopped: the commit is then refused as the branch's,
///   with how to keep it ([`not_at_the_commit`]);
/// - the lock is free once the commit is made, so the user can commit on top
///   of it before this returns (during a `post-commit` hook). That is refused
///   too: the user's commit is never returned as the server's.
///
/// It has no time limit: hooks and signing that never end hold `index.lock`
/// until the user stops them.
///
/// It never concludes a merge: with one in progress it is refused before
/// anything is staged.
///
/// A commit git gave up leaves every change in the checkout (staged). The
/// message is kept as given (but for surplus blank space), and the author and
/// committer are the server's, whatever the user's config.
pub(crate) async fn commit_all(
    repo: &Path,
    branch: &str,
    expected_head: &str,
    message: &str,
) -> Result<String, AppError> {
    ensure_not_merging(repo).await?;
    run_git_ok(repo, &["add", "-A"], "Commit failed").await?;
    guarded_commit(repo, branch, expected_head, None, message).await
}

/// The commit of [`commit_all`], whose doc says what protects it. With `theirs`
/// it concludes the merge of that commit instead ([`super::checkout_merge::commit_merge`]), and is
/// only made, and only returned, with both parents.
///
/// `-a` also stages whatever git tracks, conflicts included: what must not be
/// committed is refused before this.
pub(super) async fn guarded_commit(
    repo: &Path,
    branch: &str,
    expected_head: &str,
    theirs: Option<&str>,
    message: &str,
) -> Result<String, AppError> {
    let full_ref = format!("refs/heads/{branch}");
    let parents: Vec<&str> = std::iter::once(expected_head).chain(theirs).collect();
    let mut args = vec!["commit", "-a"];
    if theirs.is_none() {
        // A merge needs no changes to be committed.
        args.push("--allow-empty");
    }
    args.extend(["--no-status", "--cleanup=whitespace", "-e", "-m", message]);
    let merge_guard = if theirs.is_some() { MERGE_GUARD } else { NO_MERGE_GUARD };
    let mut commit = git_command(repo, &args);
    commit
        // These win over every `user.*`, `author.*` and `committer.*` setting.
        .env("GIT_AUTHOR_NAME", COMMIT_NAME)
        .env("GIT_AUTHOR_EMAIL", AUTHOR_EMAIL)
        .env("GIT_COMMITTER_NAME", COMMIT_NAME)
        .env("GIT_COMMITTER_EMAIL", COMMITTER_EMAIL)
        .env("GIT_EDITOR", format!("{merge_guard} && {COMMIT_GUARD}"))
        .env(GUARD_REF, &full_ref)
        .env(GUARD_PARENT, expected_head)
        .env(GUARD_MERGE, theirs.unwrap_or_default());
    let output = run_command(commit, "commit", None).await?;

    // The branch's own tip, never HEAD: the lock is free again, and the user
    // may already be on another branch. It is read even when git failed: git
    // moves the branch before it writes the index, which can still fail.
    let tip = commit_sha(repo, &full_ref, "Could not read the new commit").await?;
    if server_commit_message(repo, &tip, &parents).await?.is_some() {
        return Ok(tip);
    }
    if !output.ok() {
        // The guard's refusal, rather than git's "problem with the editor".
        ensure_on_branch(repo, branch, Some(expected_head)).await?;
        match theirs {
            Some(theirs) => ensure_merging(repo, theirs).await?,
            None => ensure_not_merging(repo).await?,
        }
        return Err(output.failure("Commit failed"));
    }
    Err(not_at_the_commit(repo, branch, &parents, &tip, &output).await?)
}

/// Why [`guarded_commit`] can't return the commit git made on `parents` (its
/// `output`): `branch` is at `tip`, not at that commit. Says how to keep the
/// commit, and works for a task's Retry and for another request on the PR card:
/// both start from [`unrecorded_commit`]. A merge is not done again: one that
/// is on the branch is accepted, whoever committed it.
async fn not_at_the_commit(
    repo: &Path,
    branch: &str,
    parents: &[&str],
    tip: &str,
    output: &GitOutput,
) -> Result<AppError, AppError> {
    let merge = parents.len() > 1;
    let made = match printed_commit(&output.stdout) {
        Some(sha) => commit_sha(repo, &sha, "Could not read the new commit").await?,
        None => head_sha(repo).await?,
    };
    let known = server_commit_message(repo, &made, parents).await?.is_some();
    let short = short_sha(&made);
    let commit = if known { format!("Commit {short}") } else { "The commit".to_string() };

    if parents.first() != Some(&tip) {
        let what_next = if merge {
            format!("Both are on {branch}: check them, then try again to go on with both.")
        } else {
            format!("Move that one to a branch of its own, so that {branch} is back at the first one, then retry: the first one is kept.")
        };
        return Ok(AppError::Precondition {
            code: HEAD_MOVED,
            message: format!(
                "{commit} was made, but another commit was made on {branch} right after it ({}). {what_next}",
                short_sha(tip)
            ),
            files: vec![],
        });
    }
    // The user may have switched again since: only a checkout that is at the
    // commit tells where it is.
    let place = if known && head_sha(repo).await? == made {
        let found = current_branch(repo).await?;
        let found = found.as_deref().unwrap_or("a detached HEAD");
        format!("is on {found}, not on {branch}")
    } else {
        format!("is not on {branch}")
    };
    let retry = if merge { String::new() } else { format!(" Retrying on {branch} does the work again.") };
    let keep = match (known, merge) {
        (false, _) => String::new(),
        (true, true) => format!(" To keep the commit, run `git merge --ff-only {short}` on {branch}, then try again."),
        (true, false) => {
            format!(" To keep the commit instead, run `git merge --ff-only {short}` on {branch} before retrying.")
        }
    };
    Ok(AppError::Precondition {
        code: WRONG_BRANCH,
        message: format!("{commit} {place}: the checkout changed while it was being made.{retry}{keep}"),
        files: vec![],
    })
}

/// The commit `git commit` says it made: `[<branch> <short sha>] <subject>` is
/// the first line of its output (hooks write to stderr). A branch name has no
/// spaces.
fn printed_commit(stdout: &[u8]) -> Option<String> {
    let stdout = String::from_utf8_lossy(stdout);
    let (place, _) = stdout.lines().next()?.split_once("] ")?;
    let sha = place.rsplit(' ').next()?;
    (!sha.is_empty() && sha.bytes().all(|b| b.is_ascii_hexdigit())).then(|| sha.to_string())
}

/// The commit the server made on `branch` for a run that started at
/// `expected_head`, when the checkout is at it: a crash or a failed database
/// write right after [`commit_all`] leaves one that no row names. `message` is
/// the one the server would have used. `None` for anything else, such as a
/// commit of the user's or more than one commit. Only reads.
pub(crate) async fn unrecorded_commit(
    repo: &Path,
    branch: &str,
    expected_head: &str,
    message: &str,
) -> Result<Option<String>, AppError> {
    if current_branch(repo).await?.as_deref() != Some(branch) {
        return Ok(None);
    }
    let head = head_sha(repo).await?;
    if head == expected_head {
        return Ok(None);
    }
    let found = server_commit_message(repo, &head, &[expected_head]).await?;
    // A hook may have added to the line, such as a ticket's number.
    let same = found.is_some_and(|found| first_line(&found).contains(first_line(message)));
    Ok(same.then_some(head))
}

/// The message of the commit `sha` when the server made it on `parents`, `None`
/// for any other commit.
async fn server_commit_message(repo: &Path, sha: &str, parents: &[&str]) -> Result<Option<String>, AppError> {
    // The commit as it is stored: no config of the user's changes this output.
    let raw = run_git_ok(repo, &["cat-file", "commit", sha], "Could not read the last commit").await?;
    Ok(parse_server_commit(&raw.stdout, parents))
}

/// The message of the stored commit `raw` when it is the server's on `parents`:
/// exactly those, in that order, with exactly the server's committer. So a
/// merge is never taken for a task's commit, nor the other way around.
fn parse_server_commit(raw: &[u8], parents: &[&str]) -> Option<String> {
    let raw = String::from_utf8_lossy(raw);
    // A header's own extra lines (a signature) start with a space, so they are
    // never read as another header, nor as the blank line that ends them.
    let (headers, message) = raw.split_once("\n\n")?;
    let values = |name: &'static str| headers.lines().filter_map(move |line| line.strip_prefix(name));
    // Followed by the date.
    let committer = format!("{COMMIT_NAME} <{COMMITTER_EMAIL}> ");
    (values("parent ").eq(parents.iter().copied()) && values("committer ").any(|c| c.starts_with(&committer)))
        .then(|| message.to_string())
}

/// The first line of a commit message (git trims the end of each line).
fn first_line(message: &str) -> &str {
    message.lines().next().unwrap_or_default().trim_end()
}

/// Paths changed between two commits (a rename lists both paths).
pub(crate) async fn changed_files(
    repo: &Path,
    from: &str,
    to: &str,
) -> Result<Vec<String>, AppError> {
    reject_option_like("commit", from)?;
    reject_option_like("commit", to)?;
    let output = run_git_ok(
        repo,
        &["diff", "--name-only", "-z", "--no-renames", from, to, "--"],
        "Could not list changed files",
    )
    .await?;
    Ok(split_z(&output.stdout))
}

/// Unified diff between two commits `from` and `to`, safely truncated to
/// `max_bytes` on a UTF-8 boundary. Returns `(diff_text, was_truncated)`.
pub(crate) async fn unified_diff(
    repo: &Path,
    from: &str,
    to: &str,
    max_bytes: usize,
) -> Result<(String, bool), AppError> {
    reject_option_like("commit", from)?;
    reject_option_like("commit", to)?;
    let output = run_git_ok(
        repo,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--no-color",
            "--no-renames",
            from,
            to,
            "--",
        ],
        "Could not read the diff",
    )
    .await?;
    let full = String::from_utf8_lossy(&output.stdout);
    if full.len() <= max_bytes {
        return Ok((full.into_owned(), false));
    }
    let mut end = max_bytes;
    while end > 0 && !full.is_char_boundary(end) {
        end -= 1;
    }
    Ok((full[..end].to_string(), true))
}

/// The `{files, diff}` JSON that `agent_service::extract_changes_data` stores,
/// computed only between two commits, never from the working tree.
///
/// That function's per-file builder reads the working tree, so the fields are
/// mirrored here: `path`, `status` (`added` | `deleted` | `modified`),
/// `additions`, `deletions`, `oldContent`, `newContent`. A content field is
/// left out when the blob is over 500 KB or is not UTF-8.
///
/// The user's diff settings never shape it: no external diff or textconv
/// driver runs, and the patch always has `a/` and `b/` prefixes
/// (`diff.noprefix` and `diff.mnemonicPrefix` are overridden).
pub(crate) async fn changes_data(repo: &Path, from: &str, to: &str) -> Result<String, AppError> {
    reject_option_like("commit", from)?;
    reject_option_like("commit", to)?;

    let name_status = run_git_ok(
        repo,
        &[
            "diff",
            "--name-status",
            "-z",
            "--no-renames",
            from,
            to,
            "--",
        ],
        "Could not list changed files",
    )
    .await?;
    let numstat = run_git_ok(
        repo,
        &["diff", "--numstat", "-z", "--no-textconv", "--no-renames", from, to, "--"],
        "Could not count changed lines",
    )
    .await?;
    let diff = run_git_ok(
        repo,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--no-color",
            "--no-renames",
            from,
            to,
            "--",
        ],
        "Could not read the diff",
    )
    .await?;

    let counts = parse_numstat_z(&numstat.stdout);
    let mut files = Vec::new();
    for (status, path) in parse_name_status_z(&name_status.stdout)? {
        let (additions, deletions) = counts.get(&path).copied().unwrap_or((0, 0));
        files.push(file_json(repo, from, to, status, &path, additions, deletions).await);
    }

    let diff = String::from_utf8_lossy(&diff.stdout).into_owned();
    serde_json::to_string(&json!({ "files": files, "diff": diff }))
        .map_err(|e| AppError::Internal(anyhow::anyhow!("Failed to serialize changes data: {e}")))
}

/// One `files` entry, with the same fields as `get_changed_file_list`.
async fn file_json(
    repo: &Path,
    from: &str,
    to: &str,
    status: &str,
    path: &str,
    additions: i64,
    deletions: i64,
) -> Value {
    let mut file = json!({
        "path": path,
        "status": status,
        "additions": additions,
        "deletions": deletions,
    });
    match status {
        "added" => {
            file["oldContent"] = json!("");
            if let Some(content) = blob_text(repo, to, path).await {
                if additions == 0 {
                    file["additions"] = json!(content.lines().count() as i64);
                }
                file["newContent"] = json!(content);
            }
        }
        "deleted" => {
            if let Some(content) = blob_text(repo, from, path).await {
                file["oldContent"] = json!(content);
            }
            file["newContent"] = json!("");
        }
        _ => {
            if let Some(content) = blob_text(repo, from, path).await {
                file["oldContent"] = json!(content);
            }
            if let Some(content) = blob_text(repo, to, path).await {
                file["newContent"] = json!(content);
            }
        }
    }
    file
}

/// The exact content of `path` at commit `rev`, if it is UTF-8 and within the
/// size limit.
async fn blob_text(repo: &Path, rev: &str, path: &str) -> Option<String> {
    let output = run_git(repo, &["show", &format!("{rev}:{path}")])
        .await
        .ok()?;
    if !output.ok() || output.stdout.len() > MAX_CONTENT_SIZE {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

/// The url of the `origin` remote, without the credentials it may have. `None`
/// when there is no `origin`.
pub(crate) async fn origin_url(repo: &Path) -> Result<Option<String>, AppError> {
    let output = run_git(repo, &["remote", "get-url", "origin"]).await?;
    match output.code {
        Some(0) => {
            let url = without_credentials(&output.line());
            Ok((!url.is_empty()).then_some(url))
        }
        // git exits with 2 when the remote does not exist.
        Some(2) => Ok(None),
        _ => Err(output.failure("Could not read the origin remote")),
    }
}

/// Pushes `refs/heads/<name>` to the same ref on `origin` (never forced).
/// Git never prompts for credentials on the terminal (`GIT_TERMINAL_PROMPT=0`);
/// what may still wait for an answer (a credential manager, SSH) and the
/// `pre-push` hook have [`PUSH_TIMEOUT`], then the push is stopped and fails.
/// Pushing again is safe: it is the same ref. The push is over when git exits,
/// whatever its hooks left running.
pub(crate) async fn push_branch(repo: &Path, name: &str) -> Result<(), AppError> {
    push_branch_within(repo, name, PUSH_TIMEOUT).await
}

/// [`push_branch`] with its time limit, for tests.
async fn push_branch_within(repo: &Path, name: &str, limit: Duration) -> Result<(), AppError> {
    let refspec = format!("refs/heads/{name}:refs/heads/{name}");
    let Some(output) = run_git_within(repo, &["push", "origin", &refspec], limit).await? else {
        return Err(AppError::Internal(anyhow::anyhow!(
            "Push timed out after {} minutes. Check that git can reach origin without asking for credentials and that no pre-push hook is stuck, then try again.",
            PUSH_TIMEOUT.as_secs() / 60
        )));
    };
    if output.ok() {
        Ok(())
    } else {
        Err(output.failure("Push failed"))
    }
}

/// Checks that the checkout is on `branch`, at `expected_head` when given, and
/// has no merge in progress and no uncommitted changes. Returns the first
/// failure as a precondition.
pub(crate) async fn ensure_clean_on_branch(
    repo: &Path,
    branch: &str,
    expected_head: Option<&str>,
) -> Result<(), AppError> {
    ensure_on_branch(repo, branch, expected_head).await?;
    ensure_not_merging(repo).await?;
    let files = dirty_files(repo).await?;
    if !files.is_empty() {
        return Err(dirty_tree_error(files));
    }
    Ok(())
}

/// Refuses while any merge is in progress: the next commit, whoever makes it,
/// concludes it. It may show no uncommitted changes, as when every conflict was
/// resolved with our own version.
pub(crate) async fn ensure_not_merging(repo: &Path) -> Result<(), AppError> {
    if merge_head(repo).await?.is_none() {
        return Ok(());
    }
    Err(AppError::Precondition {
        code: MERGE_IN_PROGRESS,
        message: "A merge is in progress in the checkout, and a commit made now would finish it. Commit the merge or give it up first, then try again. `git merge --abort` also drops any other change in the files it touches.".to_string(),
        files: vec![],
    })
}

/// Checks that the merge in progress is the one of `theirs`.
pub(super) async fn ensure_merging(repo: &Path, theirs: &str) -> Result<(), AppError> {
    if merge_head(repo).await?.as_deref() == Some(theirs) {
        return Ok(());
    }
    Err(AppError::Conflict(format!(
        "The merge of {} is no longer in progress. Nothing was committed.",
        short_sha(theirs)
    )))
}

/// The `DIRTY_TREE` refusal, naming the uncommitted `files`.
pub(crate) fn dirty_tree_error(files: Vec<String>) -> AppError {
    AppError::Precondition {
        code: DIRTY_TREE,
        message: "The checkout has uncommitted changes. Commit or stash them first.".to_string(),
        files,
    }
}

/// [`ensure_clean_on_branch`] without the clean-tree check (Retry that keeps
/// the previous run's changes).
pub(crate) async fn ensure_on_branch(
    repo: &Path,
    branch: &str,
    expected_head: Option<&str>,
) -> Result<(), AppError> {
    let current = current_branch(repo).await?;
    if current.as_deref() != Some(branch) {
        let found = current.as_deref().unwrap_or("detached HEAD");
        return Err(AppError::Precondition {
            code: WRONG_BRANCH,
            message: format!("The checkout is on {found}. Switch to {branch} first."),
            files: vec![],
        });
    }
    if let Some(expected) = expected_head {
        let head = head_sha(repo).await?;
        if head != expected {
            return Err(AppError::Precondition {
                code: HEAD_MOVED,
                message: format!(
                    "The spec branch moved outside agent-board (expected {}, found {}). Nothing was committed.",
                    short_sha(expected),
                    short_sha(&head)
                ),
                files: vec![],
            });
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The base branch and the merge in progress
// ---------------------------------------------------------------------------

/// Updates `refs/remotes/origin/<branch>` from `origin`, and nothing else: no
/// other branch, no tag, not `FETCH_HEAD`, nothing in the checkout. Like a push
/// it never prompts on the terminal, and what may still wait for an answer has
/// [`FETCH_TIMEOUT`].
pub(crate) async fn fetch_branch(repo: &Path, branch: &str) -> Result<(), AppError> {
    fetch_branch_within(repo, branch, FETCH_TIMEOUT).await
}

/// [`fetch_branch`] with its time limit, for tests.
async fn fetch_branch_within(repo: &Path, branch: &str, limit: Duration) -> Result<(), AppError> {
    let refspec = format!("+refs/heads/{branch}:refs/remotes/origin/{branch}");
    let args = [
        "fetch",
        "--no-tags",
        "--no-write-fetch-head",
        "--no-recurse-submodules",
        "--no-auto-maintenance",
        "origin",
        &refspec,
    ];
    let Some(output) = run_git_within(repo, &args, limit).await? else {
        return Err(AppError::Internal(anyhow::anyhow!(
            "Fetch timed out after {} minutes. Check that git can reach origin without asking for credentials, then try again.",
            FETCH_TIMEOUT.as_secs() / 60
        )));
    };
    if output.ok() {
        Ok(())
    } else {
        Err(output.failure("Fetch failed"))
    }
}

/// The sha of `refs/remotes/origin/<branch>`: origin's branch as of the last
/// fetch. `None` when there is none.
pub(crate) async fn remote_tip(repo: &Path, branch: &str) -> Result<Option<String>, AppError> {
    find_commit(repo, &format!("refs/remotes/origin/{branch}"), "Could not read origin's branch").await
}

/// The commit being merged into the checkout, `None` when no merge is in
/// progress.
pub(crate) async fn merge_head(repo: &Path) -> Result<Option<String>, AppError> {
    find_commit(repo, "MERGE_HEAD", "Could not read the merge in progress").await
}

/// [`commit_sha`] of a ref that may not exist.
async fn find_commit(repo: &Path, name: &str, what: &str) -> Result<Option<String>, AppError> {
    let output = run_git(repo, &["rev-parse", "-q", "--verify", &format!("{name}^{{commit}}")]).await?;
    match output.code {
        Some(0) => Ok(Some(output.line())),
        Some(1) => Ok(None),
        _ => Err(output.failure(what)),
    }
}

/// Whether the commit `ancestor` is in the history of `commit`, or is it. One
/// that the repository no longer has is not.
pub(crate) async fn is_ancestor(repo: &Path, ancestor: &str, commit: &str) -> Result<bool, AppError> {
    reject_option_like("commit", ancestor)?;
    reject_option_like("commit", commit)?;
    let output = run_git(repo, &["merge-base", "--is-ancestor", ancestor, commit]).await?;
    match output.code {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ if find_commit(repo, ancestor, "").await.is_ok_and(|found| found.is_none()) => Ok(false),
        _ => Err(output.failure("Could not compare two commits")),
    }
}

/// The last commit two commits have in common, `None` when they have none.
pub(crate) async fn merge_base(repo: &Path, a: &str, b: &str) -> Result<Option<String>, AppError> {
    reject_option_like("commit", a)?;
    reject_option_like("commit", b)?;
    let output = run_git(repo, &["merge-base", a, b]).await?;
    match output.code {
        Some(0) => Ok(Some(output.line())),
        Some(1) => Ok(None),
        _ => Err(output.failure("Could not compare two commits")),
    }
}

// ---------------------------------------------------------------------------
// Parsing and argument helpers
// ---------------------------------------------------------------------------

/// The first 7 characters of a sha, as the user reads it.
pub(crate) fn short_sha(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

/// Refuses a value git would read as an option where a branch or commit is
/// expected.
pub(super) fn reject_option_like(what: &str, value: &str) -> Result<(), AppError> {
    if value.is_empty() || value.starts_with('-') {
        return Err(AppError::Validation(format!("Invalid {what}: {value:?}")));
    }
    Ok(())
}

/// The NUL-separated fields of `-z` output (the trailing empty field dropped).
pub(super) fn split_z(raw: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(raw)
        .split('\0')
        .filter(|field| !field.is_empty())
        .map(str::to_string)
        .collect()
}

/// One entry of `status --porcelain=v1 -z`.
pub(super) struct StatusEntry {
    /// `XY`: what changed in the index, then in the working tree.
    pub(super) code: [u8; 2],
    pub(super) path: String,
    /// Where a rename or a copy comes from.
    pub(super) from: Option<String>,
}

/// Parses `status --porcelain=v1 -z` output entry by entry. Each entry is
/// `XY <path>`; a rename or copy is followed by one more entry holding the
/// original path.
pub(super) fn parse_status_entries(raw: &[u8]) -> Result<Vec<StatusEntry>, AppError> {
    let text = String::from_utf8_lossy(raw);
    let mut fields = text.split('\0').filter(|field| !field.is_empty());
    let mut entries = Vec::new();
    while let Some(field) = fields.next() {
        let bytes = field.as_bytes();
        if bytes.len() < 4 || !bytes[0].is_ascii() || !bytes[1].is_ascii() || bytes[2] != b' ' {
            return Err(AppError::Internal(anyhow::anyhow!(
                "Unexpected git status entry: {field:?}"
            )));
        }
        let code = [bytes[0], bytes[1]];
        let renamed = code.iter().any(|c| matches!(c, b'R' | b'C'));
        let from = if renamed { fields.next().map(str::to_string) } else { None };
        entries.push(StatusEntry { code, path: field[3..].to_string(), from });
    }
    Ok(entries)
}

/// Parses `diff --name-status -z --no-renames` output into
/// `(added | deleted | modified, path)` pairs.
pub(super) fn parse_name_status_z(raw: &[u8]) -> Result<Vec<(&'static str, String)>, AppError> {
    let text = String::from_utf8_lossy(raw);
    let mut fields = text.split('\0').filter(|field| !field.is_empty());
    let mut entries = Vec::new();
    while let Some(status) = fields.next() {
        let mut path = fields.next();
        // Renames and copies carry two paths; keep the new one.
        if status.starts_with('R') || status.starts_with('C') {
            path = fields.next();
        }
        let Some(path) = path else {
            return Err(AppError::Internal(anyhow::anyhow!(
                "Unexpected git diff entry: {status:?}"
            )));
        };
        let status = match status {
            "A" => "added",
            "D" => "deleted",
            _ => "modified",
        };
        entries.push((status, path.to_string()));
    }
    Ok(entries)
}

/// Parses `diff --numstat -z --no-renames` output into line counts per path.
/// Binary files (`-`) count as 0, like `get_changed_file_list`.
pub(super) fn parse_numstat_z(raw: &[u8]) -> HashMap<String, (i64, i64)> {
    let text = String::from_utf8_lossy(raw);
    let mut fields = text.split('\0').filter(|field| !field.is_empty());
    let mut counts = HashMap::new();
    while let Some(entry) = fields.next() {
        let mut parts = entry.splitn(3, '\t');
        let additions = parts.next().and_then(|n| n.parse().ok()).unwrap_or(0);
        let deletions = parts.next().and_then(|n| n.parse().ok()).unwrap_or(0);
        let path = match parts.next() {
            Some(path) if !path.is_empty() => Some(path),
            // A rename's entry ends after the counts; old and new paths follow.
            _ => fields.next().and_then(|_old| fields.next()),
        };
        if let Some(path) = path {
            counts.insert(path.to_string(), (additions, deletions));
        }
    }
    counts
}

// ---------------------------------------------------------------------------
// Test support
// ---------------------------------------------------------------------------

/// Throwaway repositories for tests, reused by other modules' tests.
#[cfg(test)]
pub(crate) mod test_support {
    use std::io::Write;
    use std::path::{Path, PathBuf};

    use super::{git_command, split_z, AppError};

    /// Identity of commits the tests make themselves (not Agent Board's).
    const TEST_NAME: &str = "user.name=Test User";
    const TEST_EMAIL: &str = "user.email=test@example.com";

    /// A git repository in a fresh `agent-board-git-test-<uuid>` directory
    /// under `std::env::temp_dir()`, removed on drop. Every git command it runs
    /// goes through the same guarded runner as production code.
    pub(crate) struct TestRepo {
        path: PathBuf,
        /// The fresh directory, removed on drop: `path` or above it.
        root: PathBuf,
    }

    impl TestRepo {
        /// A repository on `main` with one commit (`README.md`). It sets
        /// `core.autocrlf=false` and `commit.gpgsign=false` in this repo only.
        pub(crate) fn new() -> Self {
            let repo = Self::uninitialized();
            repo.git(&["init", "-q", "-b", "main"]);
            repo.set_local_test_config();
            repo.write("README.md", "# Test repo\n");
            repo.commit("Initial commit");
            repo
        }

        /// An empty bare repository, to use as an `origin` by path.
        pub(crate) fn new_bare() -> Self {
            let repo = Self::uninitialized();
            repo.git(&["init", "-q", "--bare", "-b", "main"]);
            repo
        }

        /// [`Self::new_bare`] whose path looks like the GitHub repository
        /// `acme/app`, so that Create PR takes it for one.
        pub(crate) fn new_github_bare() -> Self {
            let mut repo = Self::uninitialized();
            repo.path = repo.root.join("github.com/acme/app");
            std::fs::create_dir_all(&repo.path).expect("create test repo dir");
            repo.git(&["init", "-q", "--bare", "-b", "main"]);
            repo
        }

        /// The path as a remote's url.
        pub(crate) fn url(&self) -> String {
            self.path.display().to_string().replace('\\', "/")
        }

        /// A fresh empty directory, not yet a repository.
        pub(super) fn uninitialized() -> Self {
            let temp = std::env::temp_dir();
            let path = temp.join(format!("agent-board-git-test-{}", uuid::Uuid::new_v4()));
            assert!(
                path.starts_with(&temp),
                "TestRepo path {} is not under {}",
                path.display(),
                temp.display()
            );
            std::fs::create_dir_all(&path).expect("create test repo dir");
            Self { root: path.clone(), path }
        }

        pub(crate) fn path(&self) -> &Path {
            &self.path
        }

        /// Writes `text` to `rel` (relative to the repo root), creating parent
        /// directories.
        pub(crate) fn write(&self, rel: &str, text: &str) {
            let full = self.path.join(rel);
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent).expect("create parent dirs");
            }
            std::fs::write(&full, text).expect("write test file");
        }

        /// Installs `script` (shell, without the `#!` line) as this repo's
        /// `name` hook.
        pub(crate) fn hook(&self, name: &str, script: &str) {
            let rel = format!(".git/hooks/{name}");
            self.write(&rel, &format!("#!/bin/sh\n{script}"));
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(self.path.join(rel), std::fs::Permissions::from_mode(0o755))
                    .expect("make the hook executable");
            }
        }

        /// Appends `text` to this temp repo's own config file, so no git
        /// config command is needed and nothing outside the repo changes.
        pub(crate) fn append_config(&self, text: &str) {
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(self.path.join(".git/config"))
                .expect("open test repo config");
            file.write_all(text.as_bytes()).expect("write test repo config");
        }

        /// Runs git in this repo and returns its trimmed stdout. Panics on
        /// failure.
        pub(crate) fn git(&self, args: &[&str]) -> String {
            let output = git_command(&self.path, args)
                .output()
                .expect("failed to start git");
            assert!(
                output.status.success(),
                "git {} failed in {}: {}",
                args.join(" "),
                self.path.display(),
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        }

        /// Stages everything and commits it as the test user. Returns the sha.
        pub(crate) fn commit(&self, message: &str) -> String {
            self.git(&["add", "-A"]);
            self.git(&[
                "-c",
                TEST_NAME,
                "-c",
                TEST_EMAIL,
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                message,
            ]);
            self.git(&["rev-parse", "HEAD"])
        }

        fn set_local_test_config(&self) {
            self.append_config("[core]\n\tautocrlf = false\n[commit]\n\tgpgsign = false\n");
        }
    }

    impl Drop for TestRepo {
        fn drop(&mut self) {
            if self.root.starts_with(std::env::temp_dir()) {
                let _ = std::fs::remove_dir_all(&self.root);
            }
        }
    }

    pub(crate) fn precondition(error: AppError) -> (&'static str, String, Vec<String>) {
        match error {
            AppError::Precondition {
                code,
                message,
                files,
            } => (code, message, files),
            other => panic!("expected a precondition error, got {other:?}"),
        }
    }

    pub(crate) const SPEC: &str = "spec/add-login-1234abcd";

    pub(crate) fn tip(repo: &TestRepo, branch: &str) -> String {
        repo.git(&["rev-parse", &format!("refs/heads/{branch}")])
    }

    /// The user's commit, made as soon as git released the lock.
    pub(crate) const USER_COMMITS_RIGHT_AFTER: &str = "rm .git/hooks/post-commit\nunset GIT_INDEX_FILE GIT_AUTHOR_NAME GIT_AUTHOR_EMAIL GIT_COMMITTER_NAME GIT_COMMITTER_EMAIL\ngit -c user.name=Me -c user.email=me@example.com commit -q --allow-empty -m Mine\n";

    /// A repository with the submodule `sub`, committed, and the submodule's own
    /// origin, which must outlive it.
    pub(crate) fn with_submodule() -> (TestRepo, TestRepo) {
        let (repo, sub) = (TestRepo::new(), TestRepo::new());
        repo.git(&["-c", "protocol.file.allow=always", "submodule", "add", "-q", &sub.url(), "sub"]);
        repo.commit("Add a submodule");
        (repo, sub)
    }

    /// The user commits in the submodule `sub`, which moves it.
    pub(crate) fn commit_in_submodule(repo: &TestRepo) {
        let args = ["-C", "sub", "-c", "user.name=u", "-c", "user.email=u@e", "commit", "-q", "--allow-empty", "-m", "Mine"];
        repo.git(&args);
    }

    /// A repo on [`SPEC`] while `main` moved on too, with what `base`, `ours`
    /// and `theirs` write in each commit. Returns the tips of both, ours first.
    pub(crate) fn diverged(
        base: impl FnOnce(&TestRepo),
        ours: impl FnOnce(&TestRepo),
        theirs: impl FnOnce(&TestRepo),
    ) -> (TestRepo, String, String) {
        let repo = TestRepo::new();
        base(&repo);
        repo.commit("Base");
        repo.git(&["switch", "-q", "-c", SPEC]);
        ours(&repo);
        let ours = repo.commit("Ours");
        repo.git(&["switch", "-q", "main"]);
        theirs(&repo);
        let theirs = repo.commit("Theirs");
        repo.git(&["switch", "-q", SPEC]);
        (repo, ours, theirs)
    }

    /// [`diverged`] with a conflict in every file of `paths`.
    pub(crate) fn conflicting(paths: &[&str]) -> (TestRepo, String, String) {
        let write = |text: &'static str| {
            move |repo: &TestRepo| paths.iter().for_each(|path| repo.write(path, text))
        };
        diverged(write("base\n"), write("ours\n"), write("theirs\n"))
    }

    pub(crate) fn read(repo: &TestRepo, rel: &str) -> String {
        std::fs::read_to_string(repo.path().join(rel)).unwrap()
    }

    pub(crate) fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    /// What a command that only looks must leave as it was: the status, where
    /// `HEAD` is, the local branches and tags, the index and every file.
    pub(crate) fn state(repo: &TestRepo) -> Vec<String> {
        let mut state = vec![
            repo.git(&["status", "--porcelain=v1", "--untracked-files=all"]),
            read(repo, ".git/HEAD"),
            repo.git(&["for-each-ref", "refs/heads", "refs/tags"]),
            repo.git(&["ls-files", "--stage"]),
        ];
        let files = repo.git(&["ls-files", "-z", "--cached", "--others"]);
        for path in files.split('\0').filter(|path| !path.is_empty()) {
            state.push(format!("{path}: {:?}", std::fs::read(repo.path().join(path)).ok()));
        }
        state
    }

    /// Work of every kind in the checkout: staged, modified and untracked.
    pub(crate) fn leave_work(repo: &TestRepo) {
        repo.write("staged.txt", "staged\n");
        repo.git(&["add", "staged.txt"]);
        repo.write("README.md", "# Edited\n");
        repo.write("untracked.txt", "untracked\n");
    }

    /// A commit with no history in common with any other.
    pub(crate) fn unrelated_commit(repo: &TestRepo) -> String {
        repo.git(&[
            "-c",
            "user.name=Me",
            "-c",
            "user.email=me@example.com",
            "commit-tree",
            "-m",
            "Another root",
            "HEAD^{tree}",
        ])
    }

    pub(crate) fn message_of(repo: &TestRepo, sha: &str) -> String {
        repo.git(&["log", "-1", "--format=%B", sha])
    }

    /// The status, one `XY <path>` per entry.
    pub(crate) fn status(repo: &TestRepo) -> Vec<String> {
        // Not trimmed at the start: an entry can begin with a space.
        let output = git_command(
            repo.path(),
            &["status", "--porcelain=v1", "-z", "--untracked-files=all", "--no-renames"],
        )
        .output()
        .unwrap();
        split_z(&output.stdout)
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use crate::services::checkout_merge::start_merge;

    fn filesystem_root() -> std::path::PathBuf {
        std::env::temp_dir()
            .ancestors()
            .last()
            .expect("temp_dir has a root")
            .to_path_buf()
    }

    // --- guard -------------------------------------------------------------

    #[tokio::test]
    #[should_panic(expected = "checkout_git test guard")]
    async fn guard_refuses_a_missing_path_outside_temp_dir() {
        let missing =
            filesystem_root().join(format!("agent-board-guard-probe-{}", uuid::Uuid::new_v4()));
        assert!(!missing.exists());
        let _ = head_sha(&missing).await;
    }

    #[tokio::test]
    #[should_panic(expected = "checkout_git test guard")]
    async fn guard_refuses_an_existing_directory_outside_temp_dir() {
        let _ = head_sha(&filesystem_root()).await;
    }

    #[tokio::test]
    #[should_panic(expected = "checkout_git test guard")]
    async fn guard_refuses_temp_dir_itself() {
        let _ = head_sha(&std::env::temp_dir()).await;
    }

    #[tokio::test]
    #[should_panic(expected = "checkout_git test guard")]
    async fn guard_refuses_a_temp_directory_that_is_not_a_repository() {
        let dir = TestRepo::uninitialized();
        let _ = head_sha(dir.path()).await;
    }

    // --- TestRepo ----------------------------------------------------------

    #[tokio::test]
    async fn test_repo_has_one_commit_on_main_and_is_removed_on_drop() {
        let repo = TestRepo::new();
        let path = repo.path().to_path_buf();
        assert!(path.starts_with(std::env::temp_dir()));
        assert!(path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("agent-board-git-test-")));
        assert_eq!(
            current_branch(&path).await.unwrap().as_deref(),
            Some("main")
        );
        assert_eq!(repo.git(&["rev-list", "--count", "HEAD"]), "1");

        drop(repo);
        assert!(!path.exists(), "TestRepo dir should be removed on drop");
    }

    // --- dirty_files -------------------------------------------------------

    #[test]
    fn parse_status_reads_entries_not_offsets() {
        let raw = b" M a.txt\0R  renamed.txt\0b.txt\0?? sub/new file.txt\0";
        let paths = |raw| -> Vec<String> {
            parse_status_entries(raw).unwrap().into_iter().map(|entry| entry.path).collect()
        };
        assert_eq!(paths(raw), ["a.txt", "renamed.txt", "sub/new file.txt"]);
        assert_eq!(paths(b""), strings(&[]));
    }

    #[test]
    fn parse_status_rejects_a_malformed_entry() {
        assert!(parse_status_entries(b"garbage\0").is_err());
    }

    #[tokio::test]
    async fn dirty_files_lists_modified_untracked_and_renamed_paths() {
        let repo = TestRepo::new();
        repo.write("a.txt", "a\n");
        repo.write("b.txt", "b\n");
        repo.commit("Add files");
        assert_eq!(
            dirty_files(repo.path()).await.unwrap(),
            Vec::<String>::new()
        );

        repo.write("a.txt", "changed\n");
        repo.write("sub/dir/new file.txt", "new\n");
        repo.git(&["mv", "b.txt", "renamed.txt"]);

        assert_eq!(
            dirty_files(repo.path()).await.unwrap(),
            vec!["a.txt", "renamed.txt", "sub/dir/new file.txt"]
        );
    }

    /// `commit -a` stages it, so it counts whatever the user's config says.
    #[tokio::test]
    async fn dirty_files_has_a_moved_submodule_that_the_config_ignores() {
        for setting in ["[submodule \"sub\"]\n\tignore = all\n", "[diff]\n\tignoreSubmodules = all\n"] {
            let (repo, _sub) = with_submodule();
            repo.append_config(setting);
            assert_eq!(dirty_files(repo.path()).await.unwrap(), strings(&[]));

            commit_in_submodule(&repo);
            repo.write("a.txt", "new\n");

            let mut files = dirty_files(repo.path()).await.unwrap();
            files.sort();
            assert_eq!(files, ["a.txt", "sub"], "{setting}");
        }
    }

    #[tokio::test]
    async fn dirty_files_has_a_submodule_with_changes_inside_unless_the_config_ignores_them() {
        let (repo, _sub) = with_submodule();
        repo.write("sub/README.md", "changed inside\n");
        assert_eq!(dirty_files(repo.path()).await.unwrap(), ["sub"]);

        repo.append_config("[submodule \"sub\"]\n\tignore = dirty\n");
        assert_eq!(dirty_files(repo.path()).await.unwrap(), strings(&[]));
    }

    // --- hidden_edits --------------------------------------------------------

    #[tokio::test]
    async fn hidden_edits_are_the_changed_files_git_takes_as_unchanged() {
        let repo = TestRepo::new();
        let names = ["edited.txt", "con espacio/ñandú.txt", "same.txt", "gone.txt", "skipped.txt", "seen.txt"];
        for name in names {
            repo.write(name, "committed\n");
        }
        repo.commit("Add files");
        assert_eq!(hidden_edits(repo.path()).await.unwrap(), strings(&[]));

        for name in &names[..4] {
            repo.git(&["update-index", "--assume-unchanged", name]);
        }
        repo.git(&["update-index", "--skip-worktree", "skipped.txt"]);
        assert_eq!(hidden_edits(repo.path()).await.unwrap(), strings(&[]), "no edits yet");

        for name in ["edited.txt", "con espacio/ñandú.txt", "skipped.txt", "seen.txt"] {
            repo.write(name, "mine\n");
        }
        // Written again, with nothing new in it.
        repo.write("same.txt", "committed\n");
        std::fs::remove_file(repo.path().join("gone.txt")).unwrap();
        let index = || std::fs::read(repo.path().join(".git/index")).unwrap();
        let (before, flags) = (index(), repo.git(&["ls-files", "-v"]));

        let mut found = hidden_edits(repo.path()).await.unwrap();

        found.sort();
        assert_eq!(found, ["con espacio/ñandú.txt", "edited.txt", "gone.txt"]);
        assert!(index() == before, "the index was written");
        assert_eq!(repo.git(&["ls-files", "-v"]), flags);
        assert_eq!(dirty_files(repo.path()).await.unwrap(), ["seen.txt"]);
    }

    // --- top_level -----------------------------------------------------------

    #[tokio::test]
    async fn top_level_is_the_folder_itself_unless_it_is_inside_the_checkout() {
        let repo = TestRepo::new();
        repo.write("pkg/app/main.txt", "x\n");
        assert_eq!(top_level(repo.path()).await.unwrap(), repo.path());

        let top = top_level(&repo.path().join("pkg/app")).await.unwrap();

        assert_eq!(top.canonicalize().unwrap(), repo.path().canonicalize().unwrap());
        assert!(!cfg!(windows) || !top.display().to_string().contains('/'), "{}", top.display());
    }

    // --- branches ----------------------------------------------------------

    #[tokio::test]
    async fn create_branch_switches_and_branch_exists_sees_it() {
        let repo = TestRepo::new();
        let base = head_sha(repo.path()).await.unwrap();
        assert!(branch_exists(repo.path(), "main").await.unwrap());
        assert!(!branch_exists(repo.path(), "spec/add-login-1234abcd")
            .await
            .unwrap());

        create_branch(repo.path(), "spec/add-login-1234abcd", &base)
            .await
            .unwrap();

        assert_eq!(
            current_branch(repo.path()).await.unwrap().as_deref(),
            Some("spec/add-login-1234abcd")
        );
        assert!(branch_exists(repo.path(), "spec/add-login-1234abcd")
            .await
            .unwrap());
        assert_eq!(head_sha(repo.path()).await.unwrap(), base);
    }

    #[tokio::test]
    async fn create_branch_refuses_an_option_like_name() {
        let repo = TestRepo::new();
        let base = head_sha(repo.path()).await.unwrap();
        let err = create_branch(repo.path(), "--orphan", &base)
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::Validation(_)), "{err:?}");
        assert_eq!(
            current_branch(repo.path()).await.unwrap().as_deref(),
            Some("main")
        );
    }

    #[tokio::test]
    async fn current_branch_is_none_on_a_detached_head() {
        let repo = TestRepo::new();
        repo.git(&["switch", "-q", "--detach", "HEAD"]);
        assert_eq!(current_branch(repo.path()).await.unwrap(), None);
    }

    // --- commit_all --------------------------------------------------------

    #[tokio::test]
    async fn commit_all_commits_every_change_as_agent_board() {
        let repo = TestRepo::new();
        let before = head_sha(repo.path()).await.unwrap();
        repo.write("README.md", "# Changed\n");
        repo.write("src/new.txt", "hello\n");

        let sha = commit_all(repo.path(), "main", &before, "T001 · Add greeting")
            .await
            .unwrap();

        assert_ne!(sha, before);
        assert_eq!(head_sha(repo.path()).await.unwrap(), sha);
        assert_eq!(repo.git(&["rev-parse", &format!("{sha}^")]), before);
        assert_eq!(
            repo.git(&["log", "-1", "--format=%an <%ae>|%cn <%ce>|%s", &sha]),
            "Agent Board <agent@agent-board.local>|Agent Board <chain@agent-board.local>|T001 · Add greeting"
        );
        assert_eq!(
            dirty_files(repo.path()).await.unwrap(),
            Vec::<String>::new()
        );
    }

    #[tokio::test]
    async fn commit_all_without_changes_makes_an_empty_commit() {
        let repo = TestRepo::new();
        let before = head_sha(repo.path()).await.unwrap();

        let sha = commit_all(repo.path(), "main", &before, "Review changes: nothing to do")
            .await
            .unwrap();

        assert_ne!(sha, before);
        assert_eq!(repo.git(&["rev-parse", &format!("{sha}^")]), before);
        assert_eq!(repo.git(&["diff", "--name-only", &before, &sha]), "");
        assert_eq!(
            repo.git(&["log", "-1", "--format=%an", &sha]),
            "Agent Board"
        );
    }

    #[tokio::test]
    async fn commit_all_reports_a_failing_pre_commit_hook() {
        let repo = TestRepo::new();
        let before = head_sha(repo.path()).await.unwrap();
        repo.hook("pre-commit", "echo 'hook says no' >&2\nexit 1\n");
        repo.write("work.txt", "partial\n");

        let err = commit_all(repo.path(), "main", &before, "T001 · Blocked")
            .await
            .unwrap_err();

        assert!(matches!(err, AppError::Internal(_)), "{err:?}");
        let text = err.to_string();
        assert!(text.contains("Commit failed: "), "{text}");
        assert!(text.contains("hook says no"), "{text}");
        assert_eq!(head_sha(repo.path()).await.unwrap(), before);
        assert_eq!(dirty_files(repo.path()).await.unwrap(), vec!["work.txt"]);
    }

    /// A repo on [`SPEC`] with a file the agent wrote, and the commit that
    /// branch is at, where `other` is too.
    fn repo_on_spec_branch() -> (TestRepo, String) {
        let repo = TestRepo::new();
        let base = repo.git(&["rev-parse", "HEAD"]);
        repo.git(&["branch", "other"]);
        repo.git(&["switch", "-q", "-c", SPEC]);
        repo.write("work.txt", "agent work\n");
        (repo, base)
    }

    /// A refused commit left no commit, the agent's file and no lock.
    fn assert_nothing_committed(repo: &TestRepo, base: &str) {
        assert_eq!(tip(repo, SPEC), base);
        assert_eq!(tip(repo, "other"), base);
        assert_eq!(
            std::fs::read_to_string(repo.path().join("work.txt")).unwrap(),
            "agent work\n"
        );
        assert!(!repo.path().join(".git/index.lock").exists(), "index.lock left");
    }

    #[tokio::test]
    async fn commit_all_is_refused_when_head_leaves_the_branch_during_the_hooks() {
        let (repo, base) = repo_on_spec_branch();
        repo.hook("pre-commit", "git symbolic-ref HEAD refs/heads/other\n");

        let err = commit_all(repo.path(), SPEC, &base, "T001 · Add login")
            .await
            .unwrap_err();

        assert_eq!(
            precondition(err),
            (
                WRONG_BRANCH,
                format!("The checkout is on other. Switch to {SPEC} first."),
                vec![]
            )
        );
        assert_nothing_committed(&repo, &base);
    }

    #[tokio::test]
    async fn commit_all_is_refused_when_the_branch_is_not_at_the_expected_head() {
        let (repo, base) = repo_on_spec_branch();
        let expected = "0".repeat(40);

        let err = commit_all(repo.path(), SPEC, &expected, "T001 · Add login")
            .await
            .unwrap_err();

        let (code, message, _) = precondition(err);
        assert_eq!(code, HEAD_MOVED);
        assert!(message.contains(&format!("(expected 0000000, found {})", &base[..7])), "{message}");
        assert_nothing_committed(&repo, &base);
    }

    #[tokio::test]
    async fn commit_all_keeps_the_user_from_switching_branches_while_hooks_run() {
        let (repo, base) = repo_on_spec_branch();
        // The user's own `git switch` (its own index) during a slow hook.
        repo.hook(
            "pre-commit",
            "unset GIT_INDEX_FILE\ngit switch other 2>.git/switch.log && touch .git/switched\nexit 0\n",
        );

        let sha = commit_all(repo.path(), SPEC, &base, "T001 · Add login")
            .await
            .unwrap();

        assert!(!repo.path().join(".git/switched").exists(), "the switch went through");
        let log = std::fs::read_to_string(repo.path().join(".git/switch.log")).unwrap();
        assert!(log.contains("index.lock"), "{log}");
        assert_eq!(current_branch(repo.path()).await.unwrap().as_deref(), Some(SPEC));
        assert_eq!(tip(&repo, SPEC), sha);
        assert_eq!(tip(&repo, "other"), base);
        assert_eq!(repo.git(&["rev-parse", &format!("{sha}^")]), base);
        assert_eq!(repo.git(&["show", "--format=", "--name-only", &sha]), "work.txt");
        assert!(!repo.path().join(".git/index.lock").exists());
    }

    /// What a hook leaves running keeps git's output open after git exits.
    #[tokio::test]
    async fn a_commit_is_over_when_git_exits_whatever_its_hook_left_running() {
        let (repo, base) = repo_on_spec_branch();
        repo.hook("pre-commit", LEFT_RUNNING);

        let started = std::time::Instant::now();
        let committed = commit_all(repo.path(), SPEC, &base, "T001 · Add login").await;
        let took = started.elapsed();
        stop_what_was_left_running(&repo, 1).await;

        assert_eq!(committed.unwrap(), tip(&repo, SPEC));
        assert!(took < Duration::from_secs(15), "{took:?}");
    }

    #[tokio::test]
    async fn commit_all_never_concludes_a_merge() {
        let (repo, ours, theirs) = conflicting(&["a.txt"]);
        start_merge(repo.path(), &theirs).await.unwrap();
        repo.write("a.txt", "resolved\n");
        repo.write("agent.txt", "the agent's\n");
        let before = (state(&repo), status(&repo));
        let message = "A merge is in progress in the checkout, and a commit made now would finish it. Commit the merge or give it up first, then try again. `git merge --abort` also drops any other change in the files it touches.";

        let err = commit_all(repo.path(), SPEC, &ours, "T001 · Add login").await.unwrap_err();

        assert_eq!(precondition(err), (MERGE_IN_PROGRESS, message.to_string(), vec![]));
        assert_eq!((state(&repo), status(&repo)), before, "nothing was staged");

        // A merge that starts after that check is seen by the commit itself.
        repo.git(&["add", "-A"]);
        let err = guarded_commit(repo.path(), SPEC, &ours, None, "T001 · Add login").await.unwrap_err();

        assert_eq!(precondition(err), (MERGE_IN_PROGRESS, message.to_string(), vec![]));
        assert_eq!(head_sha(repo.path()).await.unwrap(), ours);
        assert_eq!(merge_head(repo.path()).await.unwrap(), Some(theirs));
    }

    /// A merge resolved with our own version leaves nothing to commit, so only
    /// the merge itself tells that the checkout is busy.
    #[tokio::test]
    async fn ensure_clean_on_branch_refuses_a_merge_in_progress_without_changes() {
        let (repo, ours, theirs) = conflicting(&["a.txt"]);
        start_merge(repo.path(), &theirs).await.unwrap();
        repo.git(&["checkout", "--ours", "a.txt"]);
        repo.git(&["add", "a.txt"]);
        assert_eq!(dirty_files(repo.path()).await.unwrap(), strings(&[]));

        let err = ensure_clean_on_branch(repo.path(), SPEC, Some(&ours)).await.unwrap_err();

        assert_eq!(precondition(err).0, MERGE_IN_PROGRESS);
    }

    /// `git switch -c <new>` takes no index lock, and a `commit-msg` hook runs
    /// after the guard: the one window left.
    #[tokio::test]
    async fn commit_all_says_where_a_commit_landed_and_how_to_keep_it() {
        let (repo, base) = repo_on_spec_branch();
        repo.hook("commit-msg", "unset GIT_INDEX_FILE\ngit switch -q -c mine\n");

        let err = commit_all(repo.path(), SPEC, &base, "T001 · Add login")
            .await
            .unwrap_err();

        let landed = tip(&repo, "mine");
        let short = &landed[..7];
        assert_eq!(
            precondition(err),
            (
                WRONG_BRANCH,
                format!("Commit {short} is on mine, not on {SPEC}: the checkout changed while it was being made. Retrying on {SPEC} does the work again. To keep the commit instead, run `git merge --ff-only {short}` on {SPEC} before retrying."),
                vec![]
            )
        );
        assert_eq!(tip(&repo, SPEC), base);

        // Done as it says, Retry finds the commit.
        repo.git(&["switch", "-q", SPEC]);
        repo.git(&["merge", "-q", "--ff-only", short]);
        assert_eq!(
            unrecorded_commit(repo.path(), SPEC, &base, "T001 · Add login").await.unwrap(),
            Some(landed)
        );
    }

    #[tokio::test]
    async fn commit_all_names_no_branch_once_the_user_switched_back() {
        let (repo, base) = repo_on_spec_branch();
        repo.hook("commit-msg", "unset GIT_INDEX_FILE\ngit switch -q -c mine\n");
        repo.hook("post-commit", &format!("unset GIT_INDEX_FILE\ngit switch -q {SPEC}\n"));

        let err = commit_all(repo.path(), SPEC, &base, "T001 · Add login")
            .await
            .unwrap_err();

        assert_eq!(current_branch(repo.path()).await.unwrap().as_deref(), Some(SPEC));
        let short = tip(&repo, "mine")[..7].to_string();
        let (code, message, _) = precondition(err);
        assert_eq!(code, WRONG_BRANCH);
        assert!(message.starts_with(&format!("Commit {short} is not on {SPEC}: ")), "{message}");
        assert!(message.contains(&format!("`git merge --ff-only {short}`")), "{message}");
    }

    /// Git moves the branch before it writes the index: its exit code does not
    /// say whether the commit was made.
    #[tokio::test]
    async fn commit_all_returns_a_commit_git_made_before_it_failed() {
        let (repo, base) = repo_on_spec_branch();
        // The new index can't be put in place: a directory is in the way.
        repo.hook("commit-msg", "rm -f .git/index && mkdir -p .git/index/x\n");

        let sha = commit_all(repo.path(), SPEC, &base, "T001 · Add login")
            .await
            .unwrap();

        assert_eq!(sha, tip(&repo, SPEC));
        assert_eq!(repo.git(&["rev-parse", &format!("{sha}^")]), base);
    }

    #[tokio::test]
    async fn commit_all_never_returns_a_commit_the_user_made_right_after() {
        let (repo, base) = repo_on_spec_branch();
        repo.hook("post-commit", USER_COMMITS_RIGHT_AFTER);

        let err = commit_all(repo.path(), SPEC, &base, "T001 · Add login")
            .await
            .unwrap_err();

        let users = tip(&repo, SPEC);
        let made = repo.git(&["rev-parse", &format!("{users}^")]);
        assert_eq!(
            precondition(err),
            (
                HEAD_MOVED,
                format!(
                    "Commit {} was made, but another commit was made on {SPEC} right after it ({}). Move that one to a branch of its own, so that {SPEC} is back at the first one, then retry: the first one is kept.",
                    &made[..7], &users[..7]
                ),
                vec![]
            )
        );

        // Done as it says, Retry finds the commit.
        let find = || unrecorded_commit(repo.path(), SPEC, &base, "T001 · Add login");
        assert_eq!(find().await.unwrap(), None);
        repo.git(&["branch", "mine"]);
        repo.git(&["update-ref", &format!("refs/heads/{SPEC}"), &made]);
        assert_eq!(find().await.unwrap(), Some(made));
    }

    #[tokio::test]
    async fn commit_all_sets_its_identity_whatever_the_users_config() {
        let (repo, base) = repo_on_spec_branch();
        for section in ["user", "author", "committer"] {
            repo.append_config(&format!("[{section}]\n\tname = Me\n\temail = me@example.com\n"));
        }

        let sha = commit_all(repo.path(), SPEC, &base, "T001 · Add login").await.unwrap();

        assert_eq!(
            repo.git(&["log", "-1", "--format=%an <%ae>|%cn <%ce>", &sha]),
            "Agent Board <agent@agent-board.local>|Agent Board <chain@agent-board.local>"
        );
        assert_eq!(
            unrecorded_commit(repo.path(), SPEC, &base, "T001 · Add login").await.unwrap(),
            Some(sha)
        );
    }

    #[tokio::test]
    async fn commit_all_commits_what_a_pre_commit_hook_stages() {
        let (repo, base) = repo_on_spec_branch();
        // A formatter hook: rewrites a file and stages it again.
        repo.hook("pre-commit", "echo formatted > work.txt\ngit add work.txt\n");

        let sha = commit_all(repo.path(), SPEC, &base, "T001 · Add login")
            .await
            .unwrap();

        assert_eq!(repo.git(&["show", &format!("{sha}:work.txt")]), "formatted");
        assert_eq!(dirty_files(repo.path()).await.unwrap(), Vec::<String>::new());
    }

    #[tokio::test]
    async fn commit_all_keeps_the_message_verbatim() {
        let (repo, mut head) = repo_on_spec_branch();
        for message in [
            "T001 · Add login",
            "T002 · Fix the form\n\nSecond paragraph.\n- item\nlast line",
            "# Heading, not a comment\n\n# another one\nbody",
        ] {
            // The first one commits work.txt, the others are empty.
            let sha = commit_all(repo.path(), SPEC, &head, message).await.unwrap();
            assert_eq!(message_of(&repo, &sha), message);
            assert_eq!(repo.git(&["rev-parse", &format!("{sha}^")]), head);
            head = sha;
        }
    }

    #[tokio::test]
    async fn commit_all_does_not_depend_on_the_users_commit_config() {
        let (repo, base) = repo_on_spec_branch();
        repo.write(".git/template.txt", "Ticket:\n# Describe the change\n");
        let template = repo.path().join(".git/template.txt");
        repo.append_config(&format!(
            "[commit]\n\tcleanup = strip\n\tverbose = true\n\tstatus = true\n\ttemplate = \"{}\"\n",
            template.display().to_string().replace('\\', "/")
        ));
        let message = "T001 · Add login\n\n# kept\nbody";

        let sha = commit_all(repo.path(), SPEC, &base, message).await.unwrap();

        assert_eq!(message_of(&repo, &sha), message);
        assert_eq!(repo.git(&["show", "--format=", "--name-only", &sha]), "work.txt");
    }

    // --- unrecorded_commit -------------------------------------------------

    #[tokio::test]
    async fn unrecorded_commit_finds_the_servers_commit_whatever_the_users_config() {
        let (repo, base) = repo_on_spec_branch();
        // Settings that change what git stores about a commit or shows of it.
        repo.append_config(
            "[log]\n\tshowSignature = true\n[format]\n\tpretty = oneline\n[color]\n\tui = always\n[i18n]\n\tcommitEncoding = ISO-8859-1\n\tlogOutputEncoding = ISO-8859-1\n",
        );
        let sha = commit_all(repo.path(), SPEC, &base, "T001 · Add login\n\nMore about it.")
            .await
            .unwrap();

        // Only the first line of the message counts.
        for message in ["T001 · Add login", "T001 · Add login  \nOther details"] {
            assert_eq!(
                unrecorded_commit(repo.path(), SPEC, &base, message).await.unwrap(),
                Some(sha.clone()),
                "{message:?}"
            );
        }
    }

    /// The identity agent-board's standard tasks set in a repository: the
    /// user's and the agent's commits then have the chain commits' author.
    const BOARD_USER: &str = "[user]\n\tname = Agent Board\n\temail = agent@agent-board.local\n";

    #[tokio::test]
    async fn unrecorded_commit_is_only_the_servers_when_the_checkout_has_its_identity() {
        let message = "T001 · Add login";
        let (repo, base) = repo_on_spec_branch();
        repo.append_config(BOARD_USER);
        let find = || unrecorded_commit(repo.path(), SPEC, &base, message);

        let sha = commit_all(repo.path(), SPEC, &base, message).await.unwrap();
        assert_eq!(find().await.unwrap(), Some(sha), "the server's");

        repo.git(&["commit", "-q", "--amend", "--no-edit"]);
        assert_eq!(find().await.unwrap(), None, "amended by the user");

        let (repo, base) = repo_on_spec_branch();
        repo.append_config(BOARD_USER);
        repo.git(&["add", "-A"]);
        repo.git(&["commit", "-q", "-m", message]);
        assert_eq!(
            unrecorded_commit(repo.path(), SPEC, &base, message).await.unwrap(),
            None,
            "the agent's own"
        );
    }

    #[tokio::test]
    async fn unrecorded_commit_finds_a_commit_whose_message_a_hook_prefixed() {
        let (repo, base) = repo_on_spec_branch();
        repo.hook("prepare-commit-msg", "msg=$(cat \"$1\")\nprintf 'ABC-12 %s\\n' \"$msg\" > \"$1\"\n");

        let sha = commit_all(repo.path(), SPEC, &base, "T001 · Add login").await.unwrap();

        assert_eq!(message_of(&repo, &sha), "ABC-12 T001 · Add login");
        assert_eq!(
            unrecorded_commit(repo.path(), SPEC, &base, "T001 · Add login").await.unwrap(),
            Some(sha)
        );
        assert_eq!(
            unrecorded_commit(repo.path(), SPEC, &base, "T002 · Add login").await.unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn unrecorded_commit_is_none_for_anything_else() {
        let (repo, base) = repo_on_spec_branch();
        let message = "T001 · Add login";
        let find = |branch: &'static str, head: String, message: &'static str| {
            let path = repo.path().to_path_buf();
            async move { unrecorded_commit(&path, branch, &head, message).await.unwrap() }
        };
        assert_eq!(find(SPEC, base.clone(), message).await, None, "nothing was committed");

        let sha = commit_all(repo.path(), SPEC, &base, message).await.unwrap();
        assert_eq!(find("other", base.clone(), message).await, None, "another branch");
        assert_eq!(find(SPEC, base.clone(), "T002 · Add login").await, None, "another task");
        assert_eq!(find(SPEC, sha.clone(), message).await, None, "recorded already");
        assert_eq!(find(SPEC, "0".repeat(40), message).await, None, "another parent");

        let by_user = repo.commit(message);
        assert_eq!(find(SPEC, sha, message).await, None, "committed by the user");
        assert_eq!(find(SPEC, base.clone(), message).await, None, "two commits on top");

        repo.git(&["switch", "-q", "--detach", &by_user]);
        assert_eq!(find(SPEC, base, message).await, None, "detached HEAD");
    }

    #[test]
    fn parse_server_commit_reads_the_raw_commit() {
        const CHAIN: &str = "Agent Board <chain@agent-board.local> 1765500000 -0300";
        let commit = |parents: &str, committer: &str, extra: &str| {
            format!("tree aaa\n{parents}author Someone <s@example.com> 1 +0000\ncommitter {committer}\n{extra}\nT001 · Add login\n\nWhy\n")
        };
        let message = |raw: String| parse_server_commit(raw.as_bytes(), &["p1"]);
        let ours = Some("T001 · Add login\n\nWhy\n".to_string());

        assert_eq!(message(commit("parent p1\n", CHAIN, "")), ours);
        // A signed commit: its header goes on in lines that start with a space.
        let signature = "gpgsig -----BEGIN PGP SIGNATURE-----\n \n parent p2\n -----END PGP SIGNATURE-----\n";
        assert_eq!(message(commit("parent p1\n", CHAIN, signature)), ours);

        assert_eq!(message(commit("parent p1\nparent p2\n", CHAIN, "")), None, "a merge");
        assert_eq!(message(commit("parent p2\n", CHAIN, "")), None, "on another commit");
        assert_eq!(message(commit("", CHAIN, "")), None, "a root commit");
        for other in [
            "Agent Board <agent@agent-board.local> 1 +0000",
            "Agent Boards <chain@agent-board.local> 1 +0000",
            "My Agent Board <chain@agent-board.local> 1 +0000",
            "Agent Board <chain@agent-board.local.example.com> 1 +0000",
        ] {
            assert_eq!(message(commit("parent p1\n", other, "")), None, "{other}");
        }
        assert_eq!(parse_server_commit(b"", &["p1"]), None);

        let merge = |parents: &str, committer: &str| {
            parse_server_commit(commit(parents, committer, "").as_bytes(), &["p1", "p2"])
        };
        assert_eq!(merge("parent p1\nparent p2\n", CHAIN), ours);
        assert_eq!(merge("parent p1\nparent p2\n", "Me <me@example.com> 1 +0000"), None, "the user's merge");
        for other in ["parent p1\n", "parent p2\nparent p1\n", "parent p1\nparent p2\nparent p3\n"] {
            assert_eq!(merge(other, CHAIN), None, "{other:?}");
        }
    }

    #[test]
    fn printed_commit_reads_gits_summary_line() {
        let printed = |text: &str| printed_commit(text.as_bytes());
        assert_eq!(
            printed("[spec/a-1234abcd 6cc5e0c] T001 · Fix [a b] c\n Author: Agent Board\n").as_deref(),
            Some("6cc5e0c")
        );
        assert_eq!(printed("[HEAD desacoplado 6cc5e0c] T001\n").as_deref(), Some("6cc5e0c"));
        assert_eq!(printed("[fix]it 6cc5e0c] T001\n").as_deref(), Some("6cc5e0c"));
        assert_eq!(printed(""), None);
        assert_eq!(printed("On branch main\n"), None);
        assert_eq!(printed("[main not-a-sha] T001\n"), None);
    }

    /// The server's own environment must not reach its commits.
    #[test]
    fn git_command_removes_every_inherited_identity_variable() {
        let repo = TestRepo::new();
        let command = git_command(repo.path(), &["commit"]);
        for role in ["AUTHOR", "COMMITTER"] {
            for field in ["NAME", "EMAIL", "DATE"] {
                let var = format!("GIT_{role}_{field}");
                assert!(
                    command.get_envs().any(|(name, value)| name == var.as_str() && value.is_none()),
                    "{var}"
                );
            }
        }
    }

    // --- changed_files / changes_data -------------------------------------

    fn file_entry<'a>(files: &'a [Value], path: &str) -> &'a Value {
        files
            .iter()
            .find(|f| f["path"] == path)
            .unwrap_or_else(|| panic!("no entry for {path} in {files:?}"))
    }

    #[tokio::test]
    async fn changed_files_and_changes_data_use_only_the_two_commits() {
        let repo = TestRepo::new();
        repo.write("keep.txt", "one\ntwo\n");
        repo.write("gone.txt", "bye\n");
        let from = repo.commit("Base");
        repo.write("keep.txt", "one\nTWO\nthree\n");
        repo.write("added.txt", "fresh\n");
        std::fs::remove_file(repo.path().join("gone.txt")).unwrap();
        let to = commit_all(repo.path(), "main", &from, "T001 · Change files")
            .await
            .unwrap();

        // Uncommitted work that must not show up.
        repo.write("added.txt", "uncommitted edit\n");
        repo.write("stray.txt", "untracked\n");

        assert_eq!(
            changed_files(repo.path(), &from, &to).await.unwrap(),
            vec!["added.txt", "gone.txt", "keep.txt"]
        );

        let data: Value =
            serde_json::from_str(&changes_data(repo.path(), &from, &to).await.unwrap()).unwrap();
        let files = data["files"].as_array().unwrap();
        assert_eq!(files.len(), 3);
        assert_eq!(
            file_entry(files, "added.txt"),
            &json!({"path": "added.txt", "status": "added", "additions": 1, "deletions": 0,
                    "oldContent": "", "newContent": "fresh\n"})
        );
        assert_eq!(
            file_entry(files, "gone.txt"),
            &json!({"path": "gone.txt", "status": "deleted", "additions": 0, "deletions": 1,
                    "oldContent": "bye\n", "newContent": ""})
        );
        assert_eq!(
            file_entry(files, "keep.txt"),
            &json!({"path": "keep.txt", "status": "modified", "additions": 2, "deletions": 1,
                    "oldContent": "one\ntwo\n", "newContent": "one\nTWO\nthree\n"})
        );

        let diff = data["diff"].as_str().unwrap();
        assert!(diff.contains("+TWO"), "{diff}");
        assert!(diff.contains("added.txt"), "{diff}");
        assert!(!diff.contains("uncommitted edit"), "{diff}");
        assert!(!diff.contains("stray.txt"), "{diff}");
    }

    #[tokio::test]
    async fn changes_data_does_not_depend_on_the_users_diff_config() {
        use std::io::Write;

        let repo = TestRepo::new();
        repo.write("keep.txt", "one\n");
        let from = repo.commit("Base");
        repo.write("keep.txt", "two\n");
        let to = repo.commit("Change");
        // The user's own diff settings, in this temp repo only: no prefixes,
        // mnemonic prefixes, and a textconv driver for every .txt file whose
        // command does not exist (git fails if it runs it).
        std::fs::OpenOptions::new()
            .append(true)
            .open(repo.path().join(".git/config"))
            .unwrap()
            .write_all(
                b"[diff]\n\tnoprefix = true\n\tmnemonicPrefix = true\n[diff \"broken\"]\n\ttextconv = agent-board-missing-textconv\n",
            )
            .unwrap();
        repo.write(".git/info/attributes", "*.txt diff=broken\n");

        let data: Value =
            serde_json::from_str(&changes_data(repo.path(), &from, &to).await.unwrap()).unwrap();

        let diff = data["diff"].as_str().unwrap();
        assert!(diff.starts_with("diff --git a/keep.txt b/keep.txt\n"), "{diff}");
        assert!(diff.contains("\n--- a/keep.txt\n+++ b/keep.txt\n"), "{diff}");
        assert!(diff.contains("\n-one\n+two\n"), "{diff}");
        let files = data["files"].as_array().unwrap();
        assert_eq!(
            file_entry(files, "keep.txt"),
            &json!({"path": "keep.txt", "status": "modified", "additions": 1, "deletions": 1,
                    "oldContent": "one\n", "newContent": "two\n"})
        );
    }

    // --- resolve_base ------------------------------------------------------

    #[tokio::test]
    async fn resolve_base_prefers_the_local_branch() {
        let repo = TestRepo::new();
        let older = head_sha(repo.path()).await.unwrap();
        let newer = repo.commit("Second");
        repo.git(&["update-ref", "refs/remotes/origin/main", &older]);

        assert_eq!(resolve_base(repo.path(), "main").await.unwrap(), newer);
    }

    #[tokio::test]
    async fn resolve_base_falls_back_to_origin_main() {
        let repo = TestRepo::new();
        let head = head_sha(repo.path()).await.unwrap();
        create_branch(repo.path(), "work", &head).await.unwrap();
        repo.git(&["update-ref", "refs/remotes/origin/main", &head]);
        repo.git(&["update-ref", "-d", "refs/heads/main"]);
        assert!(!branch_exists(repo.path(), "main").await.unwrap());

        assert_eq!(resolve_base(repo.path(), "main").await.unwrap(), head);
    }

    #[tokio::test]
    async fn resolve_base_rejects_an_unknown_branch() {
        let repo = TestRepo::new();
        let err = resolve_base(repo.path(), "nope").await.unwrap_err();
        match err {
            AppError::Validation(message) => {
                assert!(
                    message.starts_with("Base branch nope not found"),
                    "{message}"
                )
            }
            other => panic!("expected a validation error, got {other:?}"),
        }
    }

    // --- origin / push -----------------------------------------------------

    #[tokio::test]
    async fn origin_url_is_none_without_an_origin() {
        let repo = TestRepo::new();
        assert_eq!(origin_url(repo.path()).await.unwrap(), None);
    }

    #[tokio::test]
    async fn push_branch_pushes_to_a_bare_origin_under_temp_dir() {
        let remote = TestRepo::new_bare();
        let repo = TestRepo::new();
        let remote_path = remote.path().to_str().unwrap().to_string();
        repo.git(&["remote", "add", "origin", &remote_path]);
        assert_eq!(origin_url(repo.path()).await.unwrap(), Some(remote_path));

        let base = head_sha(repo.path()).await.unwrap();
        create_branch(repo.path(), "spec/push-test-1234abcd", &base)
            .await
            .unwrap();
        repo.write("pushed.txt", "pushed\n");
        let sha = commit_all(repo.path(), "spec/push-test-1234abcd", &base, "T001 · Push me")
            .await
            .unwrap();

        push_branch(repo.path(), "spec/push-test-1234abcd")
            .await
            .unwrap();

        let remote_ref = repo.git(&["ls-remote", "origin", "refs/heads/spec/push-test-1234abcd"]);
        assert_eq!(
            remote_ref,
            format!("{sha}\trefs/heads/spec/push-test-1234abcd")
        );
    }

    /// Runs `test` on a runtime that ends with it. `#[tokio::test]` waits for
    /// what reads the output of a process that outlived its kill, which can be
    /// for as long as that process lives.
    fn run_without_waiting(test: impl std::future::Future<Output = ()>) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| runtime.block_on(test)));
        runtime.shutdown_background();
        if let Err(panic) = ended {
            std::panic::resume_unwind(panic);
        }
    }

    #[test]
    fn a_push_that_hangs_is_stopped_and_reported() {
        run_without_waiting(async {
            let remote = TestRepo::new_bare();
            let (repo, _) = repo_on_spec_branch();
            repo.git(&["remote", "add", "origin", remote.path().to_str().unwrap()]);
            // Stands for a credential prompt nobody answers. It says it is alive
            // every second, for at most 30.
            repo.hook(
                "pre-push",
                "i=0\nwhile [ $i -lt 30 ]; do echo tick >> .git/ticks; sleep 1; i=$((i+1)); done\n",
            );

            let started = std::time::Instant::now();
            let err = push_branch_within(repo.path(), SPEC, Duration::from_secs(3))
                .await
                .unwrap_err();

            assert!(started.elapsed() < Duration::from_secs(15), "{:?}", started.elapsed());
            assert!(matches!(err, AppError::Internal(_)), "{err:?}");
            assert_eq!(
                err.to_string(),
                "Internal error: Push timed out after 30 minutes. Check that git can reach origin without asking for credentials and that no pre-push hook is stuck, then try again."
            );
            assert_eq!(repo.git(&["ls-remote", "origin"]), "", "nothing was pushed");
            // On Windows git's children are stopped with it.
            #[cfg(windows)]
            {
                let ticks = || std::fs::read_to_string(repo.path().join(".git/ticks")).unwrap_or_default();
                let at_timeout = ticks();
                tokio::time::sleep(Duration::from_millis(2500)).await;
                assert_eq!(ticks(), at_timeout, "the push's hook still runs");
            }
        });
    }

    /// A hook that leaves a process running, which ends when the test says so, or
    /// after about 40 seconds. It keeps git's output open after git exits.
    const LEFT_RUNNING: &str =
        "(i=0; while [ $i -lt 40 ] && [ ! -e .git/stop ]; do sleep 1; i=$((i+1)); done; echo over >> .git/over) &\n";

    /// Ends the `count` processes that [`LEFT_RUNNING`] left, before the repo is
    /// removed under them.
    async fn stop_what_was_left_running(repo: &TestRepo, count: usize) {
        repo.write(".git/stop", "");
        let over = || std::fs::read_to_string(repo.path().join(".git/over")).unwrap_or_default();
        while over().lines().count() < count {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    #[tokio::test]
    async fn a_push_is_over_when_git_exits_whatever_its_hook_left_running() {
        let remote = TestRepo::new_bare();
        let (repo, _) = repo_on_spec_branch();
        repo.git(&["remote", "add", "origin", remote.path().to_str().unwrap()]);
        let push = || push_branch_within(repo.path(), SPEC, Duration::from_secs(12));

        repo.hook("pre-push", &format!("{LEFT_RUNNING}echo 'No pushes today.' >&2\nexit 1\n"));
        let refused = push().await;
        repo.hook("pre-push", LEFT_RUNNING);
        let started = std::time::Instant::now();
        let pushed = push().await;
        let took = started.elapsed();
        stop_what_was_left_running(&repo, 2).await;

        // Git's own failure, with what was read of its output.
        let refused = refused.unwrap_err().to_string();
        assert!(refused.contains("Push failed: No pushes today."), "{refused}");
        pushed.unwrap();
        assert!(took < Duration::from_secs(10), "{took:?}");
        assert!(repo.git(&["ls-remote", "origin"]).ends_with(&format!("refs/heads/{SPEC}")));
    }

    // --- credentials ---------------------------------------------------------

    #[test]
    fn without_credentials_drops_those_of_every_url() {
        for (text, expected) in [
            (
                "fatal: unable to access 'https://ghp_TOKEN@github.com/acme/app/': Could not resolve host",
                "fatal: unable to access 'https://github.com/acme/app/': Could not resolve host",
            ),
            (
                "To https://oauth2:s3cr@t@gitlab.com/a/b.git\n ! [rejected] see http://me:pw@host:8080",
                "To https://gitlab.com/a/b.git\n ! [rejected] see http://host:8080",
            ),
            ("ssh://git@github.com/acme/app", "ssh://github.com/acme/app"),
            // Nothing to drop.
            ("see https://example.com/a?b=c@d and https://example.com/@me", "see https://example.com/a?b=c@d and https://example.com/@me"),
            ("git@github.com:acme/app.git: me@example.com", "git@github.com:acme/app.git: me@example.com"),
            ("C:/repos/app and file:///srv/a@b", "C:/repos/app and file:///srv/a@b"),
        ] {
            assert_eq!(without_credentials(text), expected);
        }
    }

    #[tokio::test]
    async fn origin_url_and_git_failures_have_no_credentials() {
        let (repo, _) = repo_on_spec_branch();
        // Nobody listens there, and no proxy is asked: nothing leaves the machine.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let host = format!("127.0.0.1:{port}/acme/app");
        repo.git(&["remote", "add", "origin", &format!("http://ghp_FAKETOKEN:x@{host}")]);
        repo.append_config("[http]\n\tproxy = \"\"\n[credential]\n\thelper = \"\"\n");

        assert_eq!(origin_url(repo.path()).await.unwrap(), Some(format!("http://{host}")));
        for error in [push_branch(repo.path(), SPEC).await, fetch_branch(repo.path(), "main").await] {
            let error = error.unwrap_err().to_string();
            assert!(error.contains(&format!("http://{host}")), "{error}");
            assert!(!error.contains("FAKETOKEN"), "{error}");
        }
    }

    // --- ensure_clean_on_branch / ensure_on_branch -------------------------

    #[tokio::test]
    async fn ensure_clean_on_branch_passes_on_a_clean_expected_branch() {
        let repo = TestRepo::new();
        let head = head_sha(repo.path()).await.unwrap();
        ensure_clean_on_branch(repo.path(), "main", Some(&head))
            .await
            .unwrap();
        ensure_clean_on_branch(repo.path(), "main", None)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn ensure_clean_on_branch_reports_wrong_branch() {
        let repo = TestRepo::new();
        let err = ensure_clean_on_branch(repo.path(), "spec/x-1234abcd", None)
            .await
            .unwrap_err();
        assert_eq!(
            precondition(err),
            (
                WRONG_BRANCH,
                "The checkout is on main. Switch to spec/x-1234abcd first.".to_string(),
                vec![]
            )
        );
    }

    #[tokio::test]
    async fn ensure_clean_on_branch_reports_a_detached_head_as_wrong_branch() {
        let repo = TestRepo::new();
        repo.git(&["switch", "-q", "--detach", "HEAD"]);
        let err = ensure_clean_on_branch(repo.path(), "main", None)
            .await
            .unwrap_err();
        assert_eq!(
            precondition(err),
            (
                WRONG_BRANCH,
                "The checkout is on detached HEAD. Switch to main first.".to_string(),
                vec![]
            )
        );
    }

    #[tokio::test]
    async fn ensure_clean_on_branch_reports_head_moved() {
        let repo = TestRepo::new();
        let expected = head_sha(repo.path()).await.unwrap();
        let found = repo.commit("Commit made outside agent-board");

        let err = ensure_clean_on_branch(repo.path(), "main", Some(&expected))
            .await
            .unwrap_err();

        assert_eq!(
            precondition(err),
            (
                HEAD_MOVED,
                format!(
                    "The spec branch moved outside agent-board (expected {}, found {}). Nothing was committed.",
                    &expected[..7],
                    &found[..7]
                ),
                vec![]
            )
        );
    }

    #[tokio::test]
    async fn ensure_clean_on_branch_reports_dirty_tree_with_files() {
        let repo = TestRepo::new();
        let head = head_sha(repo.path()).await.unwrap();
        repo.write("README.md", "# Edited by the user\n");
        repo.write("notes/todo.txt", "untracked\n");

        let err = ensure_clean_on_branch(repo.path(), "main", Some(&head))
            .await
            .unwrap_err();

        assert_eq!(
            precondition(err),
            (
                DIRTY_TREE,
                "The checkout has uncommitted changes. Commit or stash them first.".to_string(),
                vec!["README.md".to_string(), "notes/todo.txt".to_string()]
            )
        );
    }

    #[tokio::test]
    async fn ensure_clean_on_branch_returns_the_first_failure() {
        let repo = TestRepo::new();
        let expected = head_sha(repo.path()).await.unwrap();
        repo.commit("Moved");
        repo.write("dirty.txt", "dirty\n");

        let moved = ensure_clean_on_branch(repo.path(), "main", Some(&expected))
            .await
            .unwrap_err();
        assert_eq!(precondition(moved).0, HEAD_MOVED);

        let wrong = ensure_clean_on_branch(repo.path(), "other", Some(&expected))
            .await
            .unwrap_err();
        assert_eq!(precondition(wrong).0, WRONG_BRANCH);
    }

    #[tokio::test]
    async fn ensure_on_branch_allows_a_dirty_tree_but_checks_branch_and_head() {
        let repo = TestRepo::new();
        let head = head_sha(repo.path()).await.unwrap();
        repo.write("kept.txt", "previous run's changes\n");

        ensure_on_branch(repo.path(), "main", Some(&head))
            .await
            .unwrap();

        let wrong = ensure_on_branch(repo.path(), "other", Some(&head))
            .await
            .unwrap_err();
        assert_eq!(precondition(wrong).0, WRONG_BRANCH);

        let moved = ensure_on_branch(repo.path(), "main", Some(&"0".repeat(40)))
            .await
            .unwrap_err();
        assert_eq!(precondition(moved).0, HEAD_MOVED);
    }

    // --- fetch_branch / remote_tip -----------------------------------------

    /// A repo, its `origin`, and the repo of someone else who pushes there.
    fn with_origin() -> (TestRepo, TestRepo, TestRepo) {
        let (repo, origin, colleague) = (TestRepo::new(), TestRepo::new_bare(), TestRepo::new());
        for clone in [&repo, &colleague] {
            clone.git(&["remote", "add", "origin", origin.path().to_str().unwrap()]);
        }
        (repo, origin, colleague)
    }

    #[tokio::test]
    async fn fetch_branch_updates_origins_branch_and_nothing_else() {
        let (repo, _origin, colleague) = with_origin();
        colleague.git(&["branch", "gone"]);
        colleague.git(&["push", "-q", "origin", "main", "gone"]);
        assert_eq!(remote_tip(repo.path(), "main").await.unwrap(), None);
        fetch_branch(repo.path(), "gone").await.unwrap();
        fetch_branch(repo.path(), "main").await.unwrap();
        assert_eq!(
            remote_tip(repo.path(), "main").await.unwrap(),
            Some(tip(&colleague, "main"))
        );

        // Origin's history is rewritten, with a tag, and a branch is deleted.
        let rewritten = unrelated_commit(&colleague);
        colleague.git(&["update-ref", "refs/heads/main", &rewritten]);
        colleague.git(&["tag", "v2"]);
        colleague.git(&["push", "-q", "--force", "origin", "main", "v2", ":gone"]);
        // The user's own settings, which would delete and write more.
        repo.append_config(
            "[fetch]\n\tprune = true\n\tpruneTags = true\n[remote \"origin\"]\n\ttagOpt = --tags\n",
        );
        repo.git(&["tag", "mine"]);
        leave_work(&repo);
        let before = state(&repo);

        fetch_branch(repo.path(), "main").await.unwrap();

        assert_eq!(remote_tip(repo.path(), "main").await.unwrap(), Some(rewritten));
        assert_eq!(state(&repo), before);
        assert!(remote_tip(repo.path(), "gone").await.unwrap().is_some(), "another branch was pruned");
        assert!(!repo.path().join(".git/FETCH_HEAD").exists(), "FETCH_HEAD was written");
    }

    #[tokio::test]
    async fn fetch_branch_reports_gits_reason() {
        let (repo, _origin, _) = with_origin();
        let err = fetch_branch(repo.path(), "nope").await.unwrap_err().to_string();
        assert!(err.contains("Fetch failed: ") && err.contains("refs/heads/nope"), "{err}");
        assert_eq!(remote_tip(repo.path(), "nope").await.unwrap(), None);
    }

    #[test]
    fn a_fetch_that_hangs_is_stopped_and_reported() {
        run_without_waiting(async {
            let (repo, _origin, _) = with_origin();
            // Stands for a credential prompt nobody answers. It says it is alive
            // every second, for at most 30.
            repo.write(
                ".git/hang.sh",
                "i=0\nwhile [ $i -lt 30 ]; do echo tick >> .git/ticks; sleep 1; i=$((i+1)); done\n",
            );
            repo.append_config("[remote \"origin\"]\n\tuploadpack = sh .git/hang.sh\n");
            let ticks = || std::fs::read_to_string(repo.path().join(".git/ticks")).unwrap_or_default();

            let started = std::time::Instant::now();
            let err = fetch_branch_within(repo.path(), "main", Duration::from_secs(3))
                .await
                .unwrap_err();

            assert!(started.elapsed() < Duration::from_secs(15), "{:?}", started.elapsed());
            assert_eq!(
                err.to_string(),
                "Internal error: Fetch timed out after 2 minutes. Check that git can reach origin without asking for credentials, then try again."
            );
            assert_ne!(ticks(), "", "the fetch never got to origin");
            // On Windows git's children are stopped with it.
            #[cfg(windows)]
            {
                let at_timeout = ticks();
                tokio::time::sleep(Duration::from_millis(2500)).await;
                assert_eq!(ticks(), at_timeout, "what the fetch started still runs");
            }
        });
    }

    // --- is_ancestor / merge_base ------------------------------------------

    #[tokio::test]
    async fn is_ancestor_and_merge_base_follow_the_history() {
        let (repo, ours, theirs) = conflicting(&["a.txt"]);
        let base = repo.git(&["rev-parse", "main^"]);
        let path = repo.path();
        assert!(is_ancestor(path, &base, &ours).await.unwrap());
        assert!(is_ancestor(path, &ours, &ours).await.unwrap());
        assert!(!is_ancestor(path, &ours, &base).await.unwrap());
        assert!(!is_ancestor(path, &theirs, &ours).await.unwrap());
        assert_eq!(merge_base(path, &ours, &theirs).await.unwrap(), Some(base));

        let unrelated = unrelated_commit(&repo);
        assert_eq!(merge_base(path, &ours, &unrelated).await.unwrap(), None);
        assert!(!is_ancestor(path, &unrelated, &ours).await.unwrap());
        // As after the branch was rewritten and git cleaned up.
        let gone = "0".repeat(40);
        assert!(!is_ancestor(path, &gone, &ours).await.unwrap());
        // Not a "no": git does not know the commit.
        is_ancestor(path, &ours, &gone).await.unwrap_err();
        merge_base(path, &gone, &ours).await.unwrap_err();
    }

}
