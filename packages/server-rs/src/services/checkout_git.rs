//! Git commands the server runs in a user's own checkout (the implement chain).
//!
//! This module is the only place the server runs git against a checkout, and it
//! is deliberately a short allow-list:
//!
//! - `status --porcelain=v1 -z --untracked-files=all`
//! - `symbolic-ref --short -q HEAD`
//! - `rev-parse`
//! - `show-ref --verify --quiet`
//! - `switch -c <branch> <sha>`
//! - `add -A` (only when committing a task run)
//! - `commit -a --allow-empty --no-status --cleanup=whitespace -e -m <message>`,
//!   with the author, the committer and [`COMMIT_GUARD`] as the editor set in
//!   its environment. The guard itself runs only `symbolic-ref -q HEAD` and
//!   `rev-parse -q --verify HEAD`
//! - `cat-file commit <sha>`
//! - `diff`, `show`
//! - `remote get-url origin`
//! - `push origin refs/heads/<branch>:refs/heads/<branch>`
//!
//! Nothing here may discard, revert, stash, merge, rebase or delete anything in
//! a checkout, or change its configuration or remotes. Every command goes
//! through [`git_command`]. In test builds that function panics unless the
//! repository is a throwaway repo under `std::env::temp_dir()`.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt};

#[cfg(windows)]
use crate::agent::cli_runner::kill_process_tree;
use crate::error::AppError;

/// The checkout is on another branch, or on a detached HEAD.
pub(crate) const WRONG_BRANCH: &str = "WRONG_BRANCH";
/// The branch tip is not the commit agent-board expects.
pub(crate) const HEAD_MOVED: &str = "HEAD_MOVED";
/// The checkout has uncommitted changes.
pub(crate) const DIRTY_TREE: &str = "DIRTY_TREE";

/// Who the server's commits are by: their author and committer name.
const COMMIT_NAME: &str = "Agent Board";
const AUTHOR_EMAIL: &str = "agent@agent-board.local";
/// Only the server commits with this email, which is how its commits are told
/// from others ([`unrecorded_commit`]). The author's would not do: standard
/// tasks write it to a repository's config, so the user's and the agent's own
/// commits can have it.
const COMMITTER_EMAIL: &str = "chain@agent-board.local";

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

/// How long a push may take: enough for a `pre-push` hook that runs the whole
/// test suite, but a prompt nobody sees must not hold the PR card forever.
const PUSH_TIMEOUT: Duration = Duration::from_secs(30 * 60);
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
fn git_command(repo: &Path, args: &[&str]) -> std::process::Command {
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
/// be a repository root, so git cannot walk up into a parent repository.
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
            resolved.join(".git").exists(),
            "checkout_git test guard: refusing to run git in {}: not the root of a test repository",
            resolved.display()
        );
    }
}

/// Raw result of one git command. `stdout` is kept untrimmed: porcelain
/// output starts with significant spaces, and file contents must stay exact.
struct GitOutput {
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: String,
}

impl GitOutput {
    fn ok(&self) -> bool {
        self.code == Some(0)
    }

    /// Stdout as one trimmed line (shas, branch names, urls).
    fn line(&self) -> String {
        String::from_utf8_lossy(&self.stdout).trim().to_string()
    }

    /// Stderr, else stdout, else the exit code.
    fn reason(&self) -> String {
        if !self.stderr.is_empty() {
            return self.stderr.clone();
        }
        let stdout = self.line();
        if !stdout.is_empty() {
            return stdout;
        }
        match self.code {
            Some(code) => format!("git exited with code {code}"),
            None => "git was terminated".to_string(),
        }
    }

    fn failure(&self, what: &str) -> AppError {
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

/// Git could not be started (or its output not read).
fn run_error(what: &str, e: std::io::Error) -> AppError {
    AppError::Internal(anyhow::anyhow!("Failed to run git {what}: {e}"))
}

async fn run_git(repo: &Path, args: &[&str]) -> Result<GitOutput, AppError> {
    let output = tokio::process::Command::from(git_command(repo, args))
        .output()
        .await
        .map_err(|e| run_error(args.first().copied().unwrap_or_default(), e))?;
    Ok(output.into())
}

/// Runs git and turns a non-zero exit into `Internal("<what>: <reason>")`.
async fn run_git_ok(repo: &Path, args: &[&str], what: &str) -> Result<GitOutput, AppError> {
    let output = run_git(repo, args).await?;
    if output.ok() {
        Ok(output)
    } else {
        Err(output.failure(what))
    }
}

// ---------------------------------------------------------------------------
// Public helpers
// ---------------------------------------------------------------------------

/// Tracked and untracked paths with uncommitted changes. A rename is listed
/// as its new path.
pub(crate) async fn dirty_files(repo: &Path) -> Result<Vec<String>, AppError> {
    let output = run_git_ok(
        repo,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
        "Could not read the checkout status",
    )
    .await?;
    parse_status_z(&output.stdout)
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
/// A commit git gave up leaves every change in the checkout (staged). The
/// message is kept as given (but for surplus blank space), and the author and
/// committer are the server's, whatever the user's config.
pub(crate) async fn commit_all(
    repo: &Path,
    branch: &str,
    expected_head: &str,
    message: &str,
) -> Result<String, AppError> {
    run_git_ok(repo, &["add", "-A"], "Commit failed").await?;

    let full_ref = format!("refs/heads/{branch}");
    let mut commit = git_command(
        repo,
        &[
            "commit",
            "-a",
            "--allow-empty",
            "--no-status",
            "--cleanup=whitespace",
            "-e",
            "-m",
            message,
        ],
    );
    commit
        // These win over every `user.*`, `author.*` and `committer.*` setting.
        .env("GIT_AUTHOR_NAME", COMMIT_NAME)
        .env("GIT_AUTHOR_EMAIL", AUTHOR_EMAIL)
        .env("GIT_COMMITTER_NAME", COMMIT_NAME)
        .env("GIT_COMMITTER_EMAIL", COMMITTER_EMAIL)
        .env("GIT_EDITOR", COMMIT_GUARD)
        .env(GUARD_REF, &full_ref)
        .env(GUARD_PARENT, expected_head);
    let output: GitOutput = tokio::process::Command::from(commit)
        .output()
        .await
        .map_err(|e| run_error("commit", e))?
        .into();

    // The branch's own tip, never HEAD: the lock is free again, and the user
    // may already be on another branch. It is read even when git failed: git
    // moves the branch before it writes the index, which can still fail.
    let tip = commit_sha(repo, &full_ref, "Could not read the new commit").await?;
    if server_commit_message(repo, &tip, expected_head).await?.is_some() {
        return Ok(tip);
    }
    if !output.ok() {
        // The guard's refusal, rather than git's "problem with the editor".
        ensure_on_branch(repo, branch, Some(expected_head)).await?;
        return Err(output.failure("Commit failed"));
    }
    Err(not_at_the_commit(repo, branch, expected_head, &tip, &output).await?)
}

/// Why [`commit_all`] can't return the commit git made (its `output`): `branch`
/// is at `tip`, not at that commit. Says how to keep the commit, and works for
/// a task's Retry and for another request on the PR card: both start from
/// [`unrecorded_commit`].
async fn not_at_the_commit(
    repo: &Path,
    branch: &str,
    expected_head: &str,
    tip: &str,
    output: &GitOutput,
) -> Result<AppError, AppError> {
    let made = match printed_commit(&output.stdout) {
        Some(sha) => commit_sha(repo, &sha, "Could not read the new commit").await?,
        None => head_sha(repo).await?,
    };
    let known = server_commit_message(repo, &made, expected_head).await?.is_some();
    let short = short_sha(&made);
    let commit = if known { format!("Commit {short}") } else { "The commit".to_string() };

    if tip != expected_head {
        return Ok(AppError::Precondition {
            code: HEAD_MOVED,
            message: format!(
                "{commit} was made, but another commit was made on {branch} right after it ({}). Move that one to a branch of its own, so that {branch} is back at the first one, then retry: the first one is kept.",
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
    let keep = if known {
        format!(" To keep the commit instead, run `git merge --ff-only {short}` on {branch} before retrying.")
    } else {
        String::new()
    };
    Ok(AppError::Precondition {
        code: WRONG_BRANCH,
        message: format!(
            "{commit} {place}: the checkout changed while it was being made. Retrying on {branch} does the work again.{keep}"
        ),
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
    let found = server_commit_message(repo, &head, expected_head).await?;
    // A hook may have added to the line, such as a ticket's number.
    let same = found.is_some_and(|found| first_line(&found).contains(first_line(message)));
    Ok(same.then_some(head))
}

/// The message of the commit `sha` when the server made it on `parent`, `None`
/// for any other commit.
async fn server_commit_message(repo: &Path, sha: &str, parent: &str) -> Result<Option<String>, AppError> {
    // The commit as it is stored: no config of the user's changes this output.
    let raw = run_git_ok(repo, &["cat-file", "commit", sha], "Could not read the last commit").await?;
    Ok(parse_server_commit(&raw.stdout, parent))
}

/// The message of the stored commit `raw` when it is the server's on `parent`:
/// its only parent, with exactly the server's committer.
fn parse_server_commit(raw: &[u8], parent: &str) -> Option<String> {
    let raw = String::from_utf8_lossy(raw);
    // A header's own extra lines (a signature) start with a space, so they are
    // never read as another header, nor as the blank line that ends them.
    let (headers, message) = raw.split_once("\n\n")?;
    let values = |name: &'static str| headers.lines().filter_map(move |line| line.strip_prefix(name));
    // Followed by the date.
    let committer = format!("{COMMIT_NAME} <{COMMITTER_EMAIL}> ");
    (values("parent ").eq([parent]) && values("committer ").any(|c| c.starts_with(&committer)))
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

/// The url of the `origin` remote, or `None` when there is no `origin`.
pub(crate) async fn origin_url(repo: &Path) -> Result<Option<String>, AppError> {
    let output = run_git(repo, &["remote", "get-url", "origin"]).await?;
    match output.code {
        Some(0) => {
            let url = output.line();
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
    let mut child = tokio::process::Command::from(git_command(repo, &["push", "origin", &refspec]))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| run_error("push", e))?;
    let (stdout_pipe, stderr_pipe) = (child.stdout.take(), child.stderr.take());
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());

    let exited = {
        let mut reading = std::pin::pin!(async {
            tokio::join!(read_into(stdout_pipe, &mut stdout), read_into(stderr_pipe, &mut stderr));
        });
        let mut all_read = false;
        // Read while git runs, or a full pipe would stop it.
        let exited = tokio::time::timeout(limit, async {
            loop {
                tokio::select! {
                    status = child.wait() => return status,
                    _ = &mut reading, if !all_read => all_read = true,
                }
            }
        })
        .await;
        if exited.is_ok() && !all_read {
            let _ = tokio::time::timeout(OUTPUT_GRACE, reading).await;
        }
        exited
    };
    let Ok(status) = exited else {
        // Windows: git's children (its helpers, hooks, SSH) outlive it unless
        // the whole tree is killed, which needs git still running. It is: it
        // was not waited for (`id` is `None` after that), so its pid can't be
        // another process's. Dropping `child` stops git itself everywhere.
        #[cfg(windows)]
        if let Some(pid) = child.id() {
            let _ = tokio::task::spawn_blocking(move || kill_process_tree(pid)).await;
        }
        return Err(AppError::Internal(anyhow::anyhow!(
            "Push timed out after {} minutes. Check that git can reach origin without asking for credentials and that no pre-push hook is stuck, then try again.",
            PUSH_TIMEOUT.as_secs() / 60
        )));
    };
    let status = status.map_err(|e| run_error("push", e))?;
    let output: GitOutput = std::process::Output { status, stdout, stderr }.into();
    if output.ok() {
        Ok(())
    } else {
        Err(output.failure("Push failed"))
    }
}

/// Reads `pipe` into `read` until it closes. Given up half way, `read` has
/// what came until then.
async fn read_into(pipe: Option<impl AsyncRead + Unpin>, read: &mut Vec<u8>) {
    let Some(mut pipe) = pipe else { return };
    while matches!(pipe.read_buf(read).await, Ok(n) if n > 0) {}
}

/// Checks that the checkout is on `branch`, at `expected_head` when given, and
/// has no uncommitted changes. Returns the first failure as a precondition.
pub(crate) async fn ensure_clean_on_branch(
    repo: &Path,
    branch: &str,
    expected_head: Option<&str>,
) -> Result<(), AppError> {
    ensure_on_branch(repo, branch, expected_head).await?;
    let files = dirty_files(repo).await?;
    if !files.is_empty() {
        return Err(dirty_tree_error(files));
    }
    Ok(())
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
// Parsing and argument helpers
// ---------------------------------------------------------------------------

/// The first 7 characters of a sha, as the user reads it.
pub(crate) fn short_sha(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

/// Refuses a value git would read as an option where a branch or commit is
/// expected.
fn reject_option_like(what: &str, value: &str) -> Result<(), AppError> {
    if value.is_empty() || value.starts_with('-') {
        return Err(AppError::Validation(format!("Invalid {what}: {value:?}")));
    }
    Ok(())
}

/// The NUL-separated fields of `-z` output (the trailing empty field dropped).
fn split_z(raw: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(raw)
        .split('\0')
        .filter(|field| !field.is_empty())
        .map(str::to_string)
        .collect()
}

/// Parses `status --porcelain=v1 -z` output entry by entry. Each entry is
/// `XY <path>`; a rename or copy is followed by one more entry holding the
/// original path, which is skipped.
fn parse_status_z(raw: &[u8]) -> Result<Vec<String>, AppError> {
    let text = String::from_utf8_lossy(raw);
    let mut entries = text.split('\0').filter(|entry| !entry.is_empty());
    let mut files = Vec::new();
    while let Some(entry) = entries.next() {
        let bytes = entry.as_bytes();
        if bytes.len() < 4 || !bytes[0].is_ascii() || !bytes[1].is_ascii() || bytes[2] != b' ' {
            return Err(AppError::Internal(anyhow::anyhow!(
                "Unexpected git status entry: {entry:?}"
            )));
        }
        files.push(entry[3..].to_string());
        if matches!(bytes[0], b'R' | b'C') || matches!(bytes[1], b'R' | b'C') {
            entries.next();
        }
    }
    Ok(files)
}

/// Parses `diff --name-status -z --no-renames` output into
/// `(added | deleted | modified, path)` pairs.
fn parse_name_status_z(raw: &[u8]) -> Result<Vec<(&'static str, String)>, AppError> {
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
fn parse_numstat_z(raw: &[u8]) -> std::collections::HashMap<String, (i64, i64)> {
    let text = String::from_utf8_lossy(raw);
    let mut fields = text.split('\0').filter(|field| !field.is_empty());
    let mut counts = std::collections::HashMap::new();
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

    use super::git_command;

    /// Identity of commits the tests make themselves (not Agent Board's).
    const TEST_NAME: &str = "user.name=Test User";
    const TEST_EMAIL: &str = "user.email=test@example.com";

    /// A git repository in a fresh `agent-board-git-test-<uuid>` directory
    /// under `std::env::temp_dir()`, removed on drop. Every git command it runs
    /// goes through the same guarded runner as production code.
    pub(crate) struct TestRepo {
        path: PathBuf,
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
            Self { path }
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
            if self.path.starts_with(std::env::temp_dir()) {
                let _ = std::fs::remove_dir_all(&self.path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::TestRepo;
    use super::*;

    fn precondition(error: AppError) -> (&'static str, String, Vec<String>) {
        match error {
            AppError::Precondition {
                code,
                message,
                files,
            } => (code, message, files),
            other => panic!("expected a precondition error, got {other:?}"),
        }
    }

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
        assert_eq!(
            parse_status_z(raw).unwrap(),
            vec!["a.txt", "renamed.txt", "sub/new file.txt"]
        );
        assert_eq!(parse_status_z(b"").unwrap(), Vec::<String>::new());
    }

    #[test]
    fn parse_status_rejects_a_malformed_entry() {
        assert!(parse_status_z(b"garbage\0").is_err());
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

    const SPEC: &str = "spec/add-login-1234abcd";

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

    fn tip(repo: &TestRepo, branch: &str) -> String {
        repo.git(&["rev-parse", &format!("refs/heads/{branch}")])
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

    /// The user's commit, made as soon as git released the lock.
    const USER_COMMITS_RIGHT_AFTER: &str = "rm .git/hooks/post-commit\nunset GIT_INDEX_FILE GIT_AUTHOR_NAME GIT_AUTHOR_EMAIL GIT_COMMITTER_NAME GIT_COMMITTER_EMAIL\ngit -c user.name=Me -c user.email=me@example.com commit -q --allow-empty -m Mine\n";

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

    fn message_of(repo: &TestRepo, sha: &str) -> String {
        repo.git(&["log", "-1", "--format=%B", sha])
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
        let message = |raw: String| parse_server_commit(raw.as_bytes(), "p1");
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
        assert_eq!(parse_server_commit(b"", "p1"), None);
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

    #[tokio::test]
    async fn a_push_that_hangs_is_stopped_and_reported() {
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
    }

    /// What a hook leaves running keeps git's output open after git exits.
    #[tokio::test]
    async fn a_push_is_over_when_git_exits_whatever_its_hook_left_running() {
        let remote = TestRepo::new_bare();
        let (repo, _) = repo_on_spec_branch();
        repo.git(&["remote", "add", "origin", remote.path().to_str().unwrap()]);
        // It ends when the test says so, or after about 40 seconds.
        const LEFT_RUNNING: &str =
            "(i=0; while [ $i -lt 40 ] && [ ! -e .git/stop ]; do sleep 1; i=$((i+1)); done; echo over >> .git/over) &\n";
        let push = || push_branch_within(repo.path(), SPEC, Duration::from_secs(12));

        repo.hook("pre-push", &format!("{LEFT_RUNNING}echo 'No pushes today.' >&2\nexit 1\n"));
        let refused = push().await;
        repo.hook("pre-push", LEFT_RUNNING);
        let started = std::time::Instant::now();
        let pushed = push().await;
        let took = started.elapsed();
        // Both end before the repo is removed under them.
        repo.write(".git/stop", "");
        let over = || std::fs::read_to_string(repo.path().join(".git/over")).unwrap_or_default();
        while over().lines().count() < 2 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        // Git's own failure, with what was read of its output.
        let refused = refused.unwrap_err().to_string();
        assert!(refused.contains("Push failed: No pushes today."), "{refused}");
        pushed.unwrap();
        assert!(took < Duration::from_secs(10), "{took:?}");
        assert!(repo.git(&["ls-remote", "origin"]).ends_with(&format!("refs/heads/{SPEC}")));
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
}
