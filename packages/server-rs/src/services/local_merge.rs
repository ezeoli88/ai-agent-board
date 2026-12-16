//! Merge locally: a standard task's branch into its target branch, in the
//! user's own repository. It finishes a task whose repository has no GitHub or
//! GitLab remote, where Create PR can't.
//!
//! The task's branch is not in that repository: it lives in the server's own
//! clone, checked out in the task's worktree. Its commits are fetched into the
//! repository with no ref, and then:
//! - the target branch is checked out nowhere: the merge is made in memory
//!   (`merge-tree --write-tree`, then `commit-tree`) or is a fast-forward, and
//!   the branch moves with a compare-and-swap `update-ref`. No working tree
//!   changes.
//! - it is checked out, in the user's checkout or another worktree: only when
//!   that tree has no changes to tracked files and the merge writes over no file
//!   git does not track there. The merge, made in memory first, is then a
//!   fast-forward there (`merge --ff-only`).
//! - the merge has conflicts: refused, and nothing changes anywhere.
//!
//! Every git command goes through [`super::checkout_git`], whose rules hold here
//! too: nothing discards, reverts, stashes or deletes anything.

use std::path::{Path, PathBuf};

use serde::Serialize;

use super::checkout_git::{
    self, git_command, is_ancestor, read_status, reject_option_like, run_command, run_git, run_git_ok, short_sha,
    AUTHOR_EMAIL, COMMIT_NAME, DIRTY_TREE,
};
use super::checkout_merge::{ignored_in_the_way, preview_merge};
use crate::error::AppError;

/// The installed git can't merge in memory (`merge-tree --write-tree`).
pub(crate) const GIT_TOO_OLD: &str = "GIT_TOO_OLD";
/// The repository has no such target branch.
pub(crate) const TARGET_MISSING: &str = "TARGET_MISSING";
/// A rebase or bisect uses the target branch, or no single working tree has it.
pub(crate) const TARGET_BUSY: &str = "TARGET_BUSY";
/// Edits git was told to take as unchanged, which a merge replaces silently.
pub(crate) const HIDDEN_CHANGES: &str = "HIDDEN_CHANGES";
/// Files git does not track where the merge writes.
pub(crate) const UNTRACKED_FILES: &str = "UNTRACKED_FILES";
/// The task's changes conflict with the target branch.
pub(crate) const MERGE_CONFLICTS: &str = "MERGE_CONFLICTS";
/// The target branch moved while it was being merged.
pub(crate) const BRANCH_MOVED: &str = "BRANCH_MOVED";

/// The first git with `merge-tree --write-tree`.
const MIN_GIT: (u32, u32) = (2, 38);

/// How the target branch took the task's commits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MergeKind {
    /// It had no commit of its own since the task started: it moved to the
    /// task's last commit.
    FastForward,
    /// Both had commits of their own: a merge commit joins them.
    MergeCommit,
    /// It already had every commit of the task. Nothing changed.
    AlreadyMerged,
}

/// A merge that is done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Merged {
    pub(crate) kind: MergeKind,
    /// The target branch's tip now.
    pub(crate) commit: String,
    /// The working tree that has the target branch checked out, whose files
    /// the merge updated. `None` when no working tree has it.
    pub(crate) checkout: Option<PathBuf>,
}

/// The task's side of the merge.
pub(crate) struct TaskBranch<'a> {
    /// The repository the task's branch is in: its worktree.
    pub(crate) source: &'a Path,
    /// The task's branch there.
    pub(crate) branch: &'a str,
    /// The task's title, for the merge commit's message.
    pub(crate) title: &'a str,
}

/// What can be checked before anything is written anywhere: git can do it,
/// `target` exists in `repo`, and the working tree that has it checked out, if
/// any, is clean. Only looks.
pub(crate) async fn ensure_can_merge(repo: &Path, target: &str) -> Result<(), AppError> {
    ensure_git_can_merge(repo).await?;
    target_tip(repo, target).await?;
    if let Some(checkout) = checkout_of(repo, target).await? {
        ensure_clean(&checkout, target).await?;
    }
    Ok(())
}

/// Merges the task's branch into `target` in the repository at `repo` (any
/// folder in it), as the module doc says. On any refusal nothing changed but
/// the objects the fetch and the in-memory merge wrote.
pub(crate) async fn merge_task_branch(repo: &Path, target: &str, task: &TaskBranch<'_>) -> Result<Merged, AppError> {
    ensure_git_can_merge(repo).await?;
    reject_option_like("branch", task.branch)?;
    let old = target_tip(repo, target).await?;
    let checkout = checkout_of(repo, target).await?;
    if let Some(checkout) = &checkout {
        ensure_clean(checkout, target).await?;
    }

    let theirs = fetch_task_branch(repo, task).await?;
    merge_theirs_into_target(repo, target, old, checkout, theirs, task.branch, task.title).await
}

/// Merges a local branch `branch` that already lives in `repo` (such as a spec
/// branch) into `target` in the same repository. Uses the same in-memory merge
/// and compare-and-swap / clean fast-forward rules as [`merge_task_branch`].
pub(crate) async fn merge_local_branch(
    repo: &Path,
    target: &str,
    branch: &str,
    title: &str,
) -> Result<Merged, AppError> {
    ensure_git_can_merge(repo).await?;
    reject_option_like("branch", branch)?;
    if branch == target {
        return Err(AppError::Conflict(format!(
            "Cannot merge {branch} into itself."
        )));
    }
    let old = target_tip(repo, target).await?;
    let checkout = checkout_of(repo, target).await?;
    if let Some(checkout) = &checkout {
        ensure_clean(checkout, target).await?;
    }

    let theirs = local_branch_tip(repo, branch).await?;
    merge_theirs_into_target(repo, target, old, checkout, theirs, branch, title).await
}

async fn merge_theirs_into_target(
    repo: &Path,
    target: &str,
    old: String,
    checkout: Option<PathBuf>,
    theirs: String,
    branch: &str,
    title: &str,
) -> Result<Merged, AppError> {
    if is_ancestor(repo, &theirs, &old).await? {
        return Ok(Merged { kind: MergeKind::AlreadyMerged, commit: old, checkout });
    }
    let (kind, new) = if is_ancestor(repo, &old, &theirs).await? {
        (MergeKind::FastForward, theirs)
    } else {
        let preview = preview_merge(repo, &old, &theirs).await?;
        if !preview.clean {
            return Err(conflicts_error(target, preview.conflicts));
        }
        let message = merge_message(branch, target, title);
        (MergeKind::MergeCommit, commit_tree(repo, &preview.tree, &old, &theirs, &message).await?)
    };

    match &checkout {
        None => {
            // Again: it may have been checked out meanwhile.
            if let Some(found) = checkout_of(repo, target).await? {
                return Err(checked_out_meanwhile(target, &found));
            }
            move_branch(repo, target, &new, &old).await?;
        }
        Some(checkout) => fast_forward_checkout(checkout, target, &old, &new).await?,
    }
    Ok(Merged { kind, commit: new, checkout })
}

/// Tip commit of a local branch `refs/heads/<branch>` in `repo`.
async fn local_branch_tip(repo: &Path, branch: &str) -> Result<String, AppError> {
    let full_ref = format!("refs/heads/{branch}");
    let tip = run_git(repo, &["rev-parse", "-q", "--verify", &format!("{full_ref}^{{commit}}")]).await?;
    if !tip.ok() {
        return Err(AppError::Conflict(format!(
            "The branch {branch} no longer exists in {}. Nothing was merged.",
            repo.display()
        )));
    }
    Ok(tip.line())
}

// ---------------------------------------------------------------------------
// Checks
// ---------------------------------------------------------------------------

/// Refuses a git older than [`MIN_GIT`]. A version git words in a way this
/// can't read is let through: `merge-tree` itself fails if it can't.
async fn ensure_git_can_merge(repo: &Path) -> Result<(), AppError> {
    let output = run_git_ok(repo, &["version"], "Could not read the git version").await?;
    check_git_version(&output.line())
}

fn check_git_version(text: &str) -> Result<(), AppError> {
    match git_version(text) {
        Some(found) if found < MIN_GIT => Err(AppError::Precondition {
            code: GIT_TOO_OLD,
            message: format!(
                "Merge locally needs git {}.{} or newer, to merge without touching your files. This computer has {text}. Update git, then try again.",
                MIN_GIT.0, MIN_GIT.1
            ),
            files: vec![],
        }),
        _ => Ok(()),
    }
}

/// `(major, minor)` of `git version 2.50.1.windows.1`.
fn git_version(text: &str) -> Option<(u32, u32)> {
    let number = text.trim().strip_prefix("git version ")?.split_whitespace().next()?;
    let mut parts = number.split('.');
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

/// The tip of the branch `target`, which must be exactly `refs/heads/<target>`.
async fn target_tip(repo: &Path, target: &str) -> Result<String, AppError> {
    reject_option_like("branch", target)?;
    let full_ref = format!("refs/heads/{target}");
    let exists = run_git(repo, &["show-ref", "--verify", "--quiet", &full_ref]).await?;
    if !exists.ok() {
        return Err(AppError::Precondition {
            code: TARGET_MISSING,
            message: format!(
                "The branch {target} does not exist in {}. Create it there, or merge the task's branch yourself.",
                repo.display()
            ),
            files: vec![],
        });
    }
    let what = "Could not read the target branch";
    Ok(run_git_ok(repo, &["rev-parse", "--verify", &format!("{full_ref}^{{commit}}")], what).await?.line())
}

/// The working tree that has `target` checked out: the user's checkout or one
/// of its worktrees. Refuses a branch that a rebase or bisect is using, or that
/// more than one, or a missing, working tree has.
async fn checkout_of(repo: &Path, target: &str) -> Result<Option<PathBuf>, AppError> {
    let what = "Could not list the repository's worktrees";
    let listed = run_git_ok(repo, &["worktree", "list", "--porcelain", "-z"], what).await?;
    let full_ref = format!("refs/heads/{target}");
    let mut found = Vec::new();
    for tree in parse_worktrees(&listed.stdout).into_iter().filter(|tree| !tree.bare) {
        // Collected for the system's own separators: git writes `C:/`.
        let path: PathBuf = Path::new(&tree.path).components().collect();
        if let Some(what) = busy_with(&path, &full_ref) {
            return Err(busy(format!(
                "{what} of {target} is in progress in {}. Finish it, or give it up, then try again.",
                path.display()
            )));
        }
        if tree.branch.as_deref() == Some(full_ref.as_str()) {
            found.push(path);
        }
    }
    match found.as_slice() {
        [] => Ok(None),
        [path] if path.is_dir() => Ok(Some(path.clone())),
        [path] => Err(busy(format!(
            "{target} is checked out in {}, which is no longer there. Run `git worktree prune` in the repository, then try again.",
            path.display()
        ))),
        _ => Err(busy(format!("{target} is checked out in more than one worktree. Switch all but one of them to another branch, then try again."))),
    }
}

/// One entry of `worktree list --porcelain -z`.
#[derive(Debug, PartialEq, Eq)]
struct Worktree {
    path: String,
    /// `refs/heads/<name>`, `None` on a detached HEAD.
    branch: Option<String>,
    bare: bool,
}

fn parse_worktrees(raw: &[u8]) -> Vec<Worktree> {
    let text = String::from_utf8_lossy(raw);
    let mut trees: Vec<Worktree> = Vec::new();
    for field in text.split('\0') {
        if let Some(path) = field.strip_prefix("worktree ") {
            trees.push(Worktree { path: path.to_string(), branch: None, bare: false });
        } else if let Some(tree) = trees.last_mut() {
            if let Some(branch) = field.strip_prefix("branch ") {
                tree.branch = Some(branch.to_string());
            } else if field == "bare" {
                tree.bare = true;
            }
        }
    }
    trees
}

/// What uses the branch `full_ref` in the working tree at `tree`, on a detached
/// HEAD: a rebase sets it again when it ends, which would drop the merge.
fn busy_with(tree: &Path, full_ref: &str) -> Option<&'static str> {
    let git_dir = git_dir_of(tree)?;
    let read = |rel: &str| std::fs::read_to_string(git_dir.join(rel)).ok().map(|text| text.trim().to_string());
    if ["rebase-merge/head-name", "rebase-apply/head-name"].iter().any(|rel| read(rel).as_deref() == Some(full_ref)) {
        return Some("A rebase");
    }
    let short = full_ref.trim_start_matches("refs/heads/");
    if read("BISECT_START").is_some_and(|branch| branch == short || branch == full_ref) {
        return Some("A bisect");
    }
    None
}

/// The git folder of the working tree at `tree`: its `.git` folder, or the one
/// its `.git` file names.
fn git_dir_of(tree: &Path) -> Option<PathBuf> {
    let dot_git = tree.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    let text = std::fs::read_to_string(&dot_git).ok()?;
    let dir = Path::new(text.trim().strip_prefix("gitdir:")?.trim());
    Some(if dir.is_absolute() { dir.to_path_buf() } else { tree.join(dir) })
}

fn busy(message: String) -> AppError {
    AppError::Precondition { code: TARGET_BUSY, message, files: vec![] }
}

/// The working tree that has `target` checked out has no merge in progress, no
/// change to a tracked file, staged or not, and no hidden one. Files git does
/// not track are allowed: the merge is refused only if it writes where they are
/// ([`fast_forward_checkout`]).
async fn ensure_clean(checkout: &Path, target: &str) -> Result<(), AppError> {
    checkout_git::ensure_not_merging(checkout).await?;
    let files: Vec<String> = read_status(checkout)
        .await?
        .into_iter()
        .filter(|entry| &entry.code != b"??")
        .map(|entry| entry.path)
        .collect();
    if !files.is_empty() {
        return Err(AppError::Precondition {
            code: DIRTY_TREE,
            message: format!(
                "{target} is checked out in {}, which has uncommitted changes. Commit or stash them first, then click Merge locally again.",
                checkout.display()
            ),
            files,
        });
    }
    let files = checkout_git::hidden_edits(checkout).await?;
    if !files.is_empty() {
        return Err(AppError::Precondition {
            code: HIDDEN_CHANGES,
            message: format!(
                "You changed these files in {}, but git was told to take them as unchanged, so the merge could replace them without a warning. Run `git update-index --no-assume-unchanged <file>` for each one and commit or stash them, then click Merge locally again.",
                checkout.display()
            ),
            files,
        });
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The merge
// ---------------------------------------------------------------------------

/// Fetches the commits of the task's branch into `repo`, with no ref: no
/// branch, no tag and no `FETCH_HEAD` is written. Returns its tip.
async fn fetch_task_branch(repo: &Path, task: &TaskBranch<'_>) -> Result<String, AppError> {
    let full_ref = format!("refs/heads/{}", task.branch);
    let tip = run_git(task.source, &["rev-parse", "-q", "--verify", &format!("{full_ref}^{{commit}}")]).await?;
    if !tip.ok() {
        return Err(AppError::Conflict(format!(
            "The task's branch {} is not in its worktree ({}) anymore. Nothing was merged.",
            task.branch,
            task.source.display()
        )));
    }
    let tip = tip.line();
    let source = task.source.display().to_string().replace('\\', "/");
    reject_option_like("worktree", &source)?;
    let args = [
        "fetch",
        "--no-tags",
        "--no-write-fetch-head",
        "--no-recurse-submodules",
        "--no-auto-maintenance",
        &source,
        &full_ref,
    ];
    run_git_ok(repo, &args, "Could not fetch the task's commits").await?;
    let what = "The task's commits are not in the repository after the fetch";
    run_git_ok(repo, &["rev-parse", "-q", "--verify", &format!("{tip}^{{commit}}")], what).await?;
    Ok(tip)
}

fn conflicts_error(target: &str, files: Vec<String>) -> AppError {
    let message = if files.is_empty() {
        format!("The task's changes conflict with {target}, though git names no file. Nothing was changed. Ask the agent for changes, or merge the task's branch yourself.")
    } else {
        format!("The task's changes conflict with {target} in these files. Nothing was changed. Ask the agent for changes, or merge the task's branch yourself.")
    };
    AppError::Precondition { code: MERGE_CONFLICTS, message, files }
}

fn merge_message(branch: &str, target: &str, title: &str) -> String {
    let title = title.trim();
    let title = if title.is_empty() { String::new() } else { format!("{title}\n\n") };
    format!("Merge branch '{branch}' into {target}\n\n{title}Merged locally by Agent Board.")
}

/// The merge commit of `tree` on `ours` and `theirs`, by Agent Board. Only
/// writes the commit object: no ref moves.
async fn commit_tree(repo: &Path, tree: &str, ours: &str, theirs: &str, message: &str) -> Result<String, AppError> {
    for sha in [tree, ours, theirs] {
        reject_option_like("commit", sha)?;
    }
    let mut command = git_command(repo, &["commit-tree", "-p", ours, "-p", theirs, "-m", message, tree]);
    // These win over every `user.*`, `author.*` and `committer.*` setting.
    command
        .env("GIT_AUTHOR_NAME", COMMIT_NAME)
        .env("GIT_AUTHOR_EMAIL", AUTHOR_EMAIL)
        .env("GIT_COMMITTER_NAME", COMMIT_NAME)
        .env("GIT_COMMITTER_EMAIL", AUTHOR_EMAIL);
    let output = run_command(command, "commit-tree", None).await?;
    if output.ok() {
        Ok(output.line())
    } else {
        Err(output.failure("Could not make the merge commit"))
    }
}

/// Moves `target`, which no working tree has checked out, from `old` to `new`,
/// and only from `old`: git checks it under the ref's lock.
async fn move_branch(repo: &Path, target: &str, new: &str, old: &str) -> Result<(), AppError> {
    reject_option_like("commit", new)?;
    reject_option_like("commit", old)?;
    let full_ref = format!("refs/heads/{target}");
    let reason = format!("agent-board: merge locally into {target}");
    let output = run_git(repo, &["update-ref", "-m", &reason, &full_ref, new, old]).await?;
    if output.ok() {
        return Ok(());
    }
    let now = target_tip(repo, target).await?;
    if now != old {
        return Err(branch_moved(target, old, &now));
    }
    Err(output.failure("Could not move the branch"))
}

/// Brings the working tree at `checkout`, on `target` at `old`, to `new`, which
/// has `old` in its history. Checked again first: the user works there.
async fn fast_forward_checkout(checkout: &Path, target: &str, old: &str, new: &str) -> Result<(), AppError> {
    let on_target = checkout_git::current_branch(checkout).await?.as_deref() == Some(target);
    let head = checkout_git::head_sha(checkout).await?;
    if !on_target || head != old {
        let now = target_tip(checkout, target).await?;
        return Err(if now != old { branch_moved(target, old, &now) } else { checked_out_meanwhile(target, checkout) });
    }
    ensure_clean(checkout, target).await?;
    let files = ignored_in_the_way(checkout, new).await?;
    if !files.is_empty() {
        return Err(AppError::Precondition {
            code: UNTRACKED_FILES,
            message: format!(
                "The merge would write over these files in {}, which git does not track. Move or rename them, then click Merge locally again.",
                checkout.display()
            ),
            files,
        });
    }

    let mut merge = git_command(checkout, &["merge", "--ff-only", "--no-autostash", "--no-stat", new]);
    // Git asks who commits before any merge, and fails when the user's config
    // does not say it. A fast-forward commits nothing.
    merge.env("GIT_COMMITTER_NAME", COMMIT_NAME).env("GIT_COMMITTER_EMAIL", AUTHOR_EMAIL);
    let output = run_command(merge, "merge", None).await?;
    let now = target_tip(checkout, target).await?;
    if now == new {
        Ok(())
    } else if now != old {
        Err(branch_moved(target, old, &now))
    } else {
        Err(output.failure("Could not merge into the checkout"))
    }
}

fn branch_moved(target: &str, old: &str, now: &str) -> AppError {
    AppError::Precondition {
        code: BRANCH_MOVED,
        message: format!(
            "{target} moved while it was being merged (from {} to {}). Nothing was merged. Click Merge locally again.",
            short_sha(old),
            short_sha(now)
        ),
        files: vec![],
    }
}

fn checked_out_meanwhile(target: &str, checkout: &Path) -> AppError {
    busy(format!(
        "{target} was checked out in {} while it was being merged. Nothing was merged. Click Merge locally again.",
        checkout.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::checkout_git::test_support::{
        leave_work, message_of, precondition, read, state, status, strings, tip, unrelated_commit, TestRepo,
    };

    /// The task's branch, as the server names it.
    const TASK: &str = "feature/task-1";
    const TITLE: &str = "Add the feature";

    /// The user's repository: `main` with `app.txt`, and `release` at the same
    /// commit, checked out nowhere.
    fn user_repo() -> TestRepo {
        let repo = TestRepo::new();
        repo.write("app.txt", "one\n");
        repo.commit("App");
        repo.git(&["branch", "release"]);
        repo
    }

    /// The task's worktree: [`TASK`] branched from `base` of `user`, with one
    /// commit that `edit` writes. Returns it and that commit.
    fn task_worktree(user: &TestRepo, base: &str, edit: impl FnOnce(&TestRepo)) -> (TestRepo, String) {
        let source = TestRepo::new();
        source.git(&["fetch", "-q", &user.url(), &format!("+refs/heads/{base}:refs/heads/{TASK}")]);
        source.git(&["switch", "-q", TASK]);
        edit(&source);
        let commit = source.commit("Task");
        (source, commit)
    }

    fn adds_feature(repo: &TestRepo) {
        repo.write("feature.txt", "feature\n");
    }

    fn task(source: &TestRepo) -> TaskBranch<'_> {
        TaskBranch { source: source.path(), branch: TASK, title: TITLE }
    }

    /// [`state`] without the branches: every file, the index, the status and
    /// where `HEAD` is.
    fn files_and_head(repo: &TestRepo) -> Vec<String> {
        let mut state = state(repo);
        state.remove(2);
        state
    }

    fn same_folder(a: &Path, b: &Path) -> bool {
        std::fs::canonicalize(a).unwrap() == std::fs::canonicalize(b).unwrap()
    }

    fn folder_name(path: &Path) -> String {
        path.file_name().unwrap().to_string_lossy().to_string()
    }

    /// A linked worktree of `user` with `branch`, in a folder of `holder`.
    fn add_worktree(user: &TestRepo, holder: &TestRepo, branch: &str) -> PathBuf {
        let path = holder.path().join(branch);
        user.git(&["worktree", "add", "-q", &path.display().to_string().replace('\\', "/"), branch]);
        path
    }

    // --------------------------------------------- rule 1: checked out nowhere

    #[tokio::test]
    async fn fast_forwards_a_branch_checked_out_nowhere_without_touching_any_file() {
        let user = user_repo();
        let (source, task_tip) = task_worktree(&user, "release", adds_feature);
        leave_work(&user);
        let (before, main) = (files_and_head(&user), tip(&user, "main"));

        let merged = merge_task_branch(user.path(), "release", &task(&source)).await.unwrap();

        assert_eq!(merged, Merged { kind: MergeKind::FastForward, commit: task_tip.clone(), checkout: None });
        assert_eq!(tip(&user, "release"), task_tip);
        assert_eq!(tip(&user, "main"), main);
        assert_eq!(files_and_head(&user), before);
        assert!(!user.path().join("feature.txt").exists());
        assert!(!user.path().join(".git/FETCH_HEAD").exists());
        assert_eq!(user.git(&["show", "release:feature.txt"]), "feature");
    }

    #[tokio::test]
    async fn merges_with_a_commit_when_the_branch_moved_on() {
        let user = user_repo();
        let (source, task_tip) = task_worktree(&user, "release", adds_feature);
        user.git(&["switch", "-q", "release"]);
        user.write("other.txt", "other\n");
        let release = user.commit("Other");
        user.git(&["switch", "-q", "main"]);
        let before = files_and_head(&user);

        let merged = merge_task_branch(user.path(), "release", &task(&source)).await.unwrap();

        assert_eq!((merged.kind, merged.checkout.clone()), (MergeKind::MergeCommit, None));
        assert_eq!(tip(&user, "release"), merged.commit);
        assert_eq!(user.git(&["rev-parse", &format!("{}^1", merged.commit)]), release);
        assert_eq!(user.git(&["rev-parse", &format!("{}^2", merged.commit)]), task_tip);
        assert_eq!(user.git(&["show", "release:feature.txt"]), "feature");
        assert_eq!(user.git(&["show", "release:other.txt"]), "other");
        let message = message_of(&user, &merged.commit);
        assert!(message.starts_with("Merge branch 'feature/task-1' into release"), "{message}");
        assert!(message.contains(TITLE), "{message}");
        assert_eq!(user.git(&["log", "-1", "--format=%an <%ae>", &merged.commit]), "Agent Board <agent@agent-board.local>");
        assert_eq!(files_and_head(&user), before);
    }

    #[tokio::test]
    async fn moves_a_branch_only_from_the_commit_it_was_at() {
        let user = user_repo();
        let release = tip(&user, "release");
        let elsewhere = unrelated_commit(&user);

        let error = move_branch(user.path(), "release", &elsewhere, &elsewhere).await.unwrap_err();

        let (code, message, _) = precondition(error);
        assert_eq!(code, BRANCH_MOVED);
        assert!(message.contains("release moved"), "{message}");
        assert_eq!(tip(&user, "release"), release);
    }

    #[tokio::test]
    async fn refuses_a_branch_that_a_rebase_is_using() {
        let user = user_repo();
        let (source, _) = task_worktree(&user, "release", adds_feature);
        user.write(".git/rebase-merge/head-name", "refs/heads/release\n");
        let release = tip(&user, "release");

        let error = merge_task_branch(user.path(), "release", &task(&source)).await.unwrap_err();

        let (code, message, _) = precondition(error);
        assert_eq!(code, TARGET_BUSY);
        assert!(message.starts_with("A rebase of release is in progress"), "{message}");
        assert_eq!(tip(&user, "release"), release);
    }

    #[tokio::test]
    async fn refuses_a_target_branch_that_does_not_exist() {
        let user = user_repo();
        let (source, _) = task_worktree(&user, "main", adds_feature);

        let error = merge_task_branch(user.path(), "main~1", &task(&source)).await.unwrap_err();

        let (code, message, _) = precondition(error);
        assert_eq!(code, TARGET_MISSING);
        assert!(message.starts_with("The branch main~1 does not exist"), "{message}");
    }

    // ------------------------------------------------- rule 2: checked out

    #[tokio::test]
    async fn merges_into_the_checked_out_branch_of_a_clean_checkout() {
        let user = user_repo();
        let (source, task_tip) = task_worktree(&user, "main", adds_feature);
        user.write("notes.txt", "mine\n");

        let merged = merge_task_branch(user.path(), "main", &task(&source)).await.unwrap();

        assert_eq!((merged.kind, merged.commit), (MergeKind::FastForward, task_tip.clone()));
        assert!(same_folder(&merged.checkout.unwrap(), user.path()));
        assert_eq!(tip(&user, "main"), task_tip);
        assert_eq!(read(&user, ".git/HEAD"), "ref: refs/heads/main\n");
        assert_eq!(read(&user, "feature.txt"), "feature\n");
        assert_eq!(read(&user, "notes.txt"), "mine\n");
        assert_eq!(status(&user), strings(&["?? notes.txt"]));
    }

    #[tokio::test]
    async fn refuses_a_checkout_with_changes_to_tracked_files_and_changes_nothing() {
        let user = user_repo();
        let (source, _) = task_worktree(&user, "main", adds_feature);
        leave_work(&user);
        let before = state(&user);

        let error = merge_task_branch(user.path(), "main", &task(&source)).await.unwrap_err();

        let (code, message, mut files) = precondition(error);
        assert_eq!(code, DIRTY_TREE);
        assert!(message.starts_with("main is checked out in "), "{message}");
        assert!(message.contains(&folder_name(user.path())), "{message}");
        assert!(message.contains("Commit or stash them first"), "{message}");
        files.sort();
        assert_eq!(files, strings(&["README.md", "staged.txt"]));
        assert_eq!(state(&user), before);
        assert_eq!(read(&user, "README.md"), "# Edited\n");
    }

    #[tokio::test]
    async fn refuses_untracked_files_the_merge_would_write_over() {
        let user = user_repo();
        let (source, _) = task_worktree(&user, "main", adds_feature);
        user.write("feature.txt", "mine\n");
        let before = state(&user);

        let error = merge_task_branch(user.path(), "main", &task(&source)).await.unwrap_err();

        let (code, _, files) = precondition(error);
        assert_eq!(code, UNTRACKED_FILES);
        assert_eq!(files, strings(&["feature.txt"]));
        assert_eq!(state(&user), before);
        assert_eq!(read(&user, "feature.txt"), "mine\n");
    }

    #[tokio::test]
    async fn merges_into_the_worktree_that_has_the_branch() {
        let user = user_repo();
        let holder = TestRepo::new();
        let (source, task_tip) = task_worktree(&user, "release", adds_feature);
        let worktree = add_worktree(&user, &holder, "release");
        leave_work(&user);
        let before = files_and_head(&user);

        let merged = merge_task_branch(user.path(), "release", &task(&source)).await.unwrap();

        assert_eq!((merged.kind, merged.commit), (MergeKind::FastForward, task_tip.clone()));
        assert!(same_folder(&merged.checkout.unwrap(), &worktree));
        assert_eq!(tip(&user, "release"), task_tip);
        assert_eq!(std::fs::read_to_string(worktree.join("feature.txt")).unwrap(), "feature\n");
        assert_eq!(files_and_head(&user), before);
    }

    #[tokio::test]
    async fn refuses_a_worktree_with_changes_that_has_the_branch() {
        let user = user_repo();
        let holder = TestRepo::new();
        let (source, _) = task_worktree(&user, "release", adds_feature);
        let worktree = add_worktree(&user, &holder, "release");
        std::fs::write(worktree.join("app.txt"), "edited\n").unwrap();
        let (before, release) = (state(&user), tip(&user, "release"));

        let error = merge_task_branch(user.path(), "release", &task(&source)).await.unwrap_err();

        let (code, message, files) = precondition(error);
        assert_eq!(code, DIRTY_TREE);
        assert!(message.starts_with("release is checked out in "), "{message}");
        assert!(message.contains(&folder_name(holder.path())), "{message}");
        assert_eq!(files, strings(&["app.txt"]));
        assert_eq!(std::fs::read_to_string(worktree.join("app.txt")).unwrap(), "edited\n");
        assert!(!worktree.join("feature.txt").exists());
        assert_eq!(tip(&user, "release"), release);
        assert_eq!(state(&user), before);
    }

    // ------------------------------------------------- rule 3: conflicts

    #[tokio::test]
    async fn refuses_conflicts_and_changes_nothing() {
        let user = user_repo();
        let (source, _) = task_worktree(&user, "main", |repo| repo.write("app.txt", "task\n"));
        user.write("app.txt", "user\n");
        user.commit("Mine");
        user.write("notes.txt", "mine\n");
        let before = state(&user);

        let error = merge_task_branch(user.path(), "main", &task(&source)).await.unwrap_err();

        let (code, message, files) = precondition(error);
        assert_eq!(code, MERGE_CONFLICTS);
        assert!(message.contains("conflict with main"), "{message}");
        assert_eq!(files, strings(&["app.txt"]));
        assert_eq!(state(&user), before);
    }

    #[tokio::test]
    async fn refuses_conflicts_on_a_branch_checked_out_nowhere() {
        let user = user_repo();
        let (source, _) = task_worktree(&user, "release", |repo| repo.write("app.txt", "task\n"));
        user.git(&["switch", "-q", "release"]);
        user.write("app.txt", "user\n");
        user.commit("Mine");
        user.git(&["switch", "-q", "main"]);
        let before = state(&user);

        let error = merge_task_branch(user.path(), "release", &task(&source)).await.unwrap_err();

        let (code, _, files) = precondition(error);
        assert_eq!(code, MERGE_CONFLICTS);
        assert_eq!(files, strings(&["app.txt"]));
        assert_eq!(state(&user), before);
    }

    #[tokio::test]
    async fn changes_nothing_when_the_branch_already_has_the_task() {
        let user = user_repo();
        let (source, _) = task_worktree(&user, "main", adds_feature);
        user.git(&["fetch", "-q", &source.url(), &format!("{TASK}:refs/heads/done")]);
        user.git(&["merge", "-q", "--ff-only", "done"]);
        let (before, main) = (state(&user), tip(&user, "main"));

        let merged = merge_task_branch(user.path(), "main", &task(&source)).await.unwrap();

        assert_eq!((merged.kind, merged.commit), (MergeKind::AlreadyMerged, main));
        assert_eq!(state(&user), before);
    }

    #[tokio::test]
    async fn merge_local_branch_fast_forwards_target_while_checked_out_on_spec_branch() {
        let user = user_repo();
        user.git(&["switch", "-q", "-c", "spec/python-1"]);
        user.write("migrated.py", "print('ok')\n");
        let spec_tip = user.commit("Migrate");

        let merged = merge_local_branch(user.path(), "main", "spec/python-1", "Migrate to Python")
            .await
            .unwrap();

        assert_eq!((merged.kind, merged.commit, merged.checkout), (MergeKind::FastForward, spec_tip.clone(), None));
        assert_eq!(tip(&user, "main"), spec_tip);
        assert_eq!(read(&user, ".git/HEAD"), "ref: refs/heads/spec/python-1\n");
        assert_eq!(status(&user), Vec::<String>::new());
    }

    #[tokio::test]
    async fn merge_local_branch_creates_merge_commit_and_updates_checked_out_target() {
        let user = user_repo();
        user.git(&["switch", "-q", "-c", "spec/python-2"]);
        user.write("spec_file.py", "x = 1\n");
        let spec_tip = user.commit("Spec work");
        user.git(&["switch", "-q", "main"]);
        user.write("main_file.txt", "main\n");
        user.commit("Main work");

        let merged = merge_local_branch(user.path(), "main", "spec/python-2", "Migrate to Python")
            .await
            .unwrap();

        assert_eq!(merged.kind, MergeKind::MergeCommit);
        assert!(merged.checkout.is_some());
        assert_eq!(tip(&user, "main"), merged.commit);
        assert_eq!(read(&user, "spec_file.py"), "x = 1\n");
        assert_eq!(read(&user, "main_file.txt"), "main\n");
        assert!(message_of(&user, &merged.commit).contains("Merge branch 'spec/python-2' into main"));
        assert!(is_ancestor(user.path(), &spec_tip, &merged.commit).await.unwrap());
    }

    // ------------------------------------------------- git version

    #[test]
    fn reads_the_git_version_and_refuses_one_older_than_2_38() {
        assert_eq!(git_version("git version 2.50.1.windows.1"), Some((2, 50)));
        assert_eq!(git_version("git version 2.39.3 (Apple Git-145)"), Some((2, 39)));
        assert_eq!(git_version("something else"), None);
        assert!(check_git_version("git version 2.38.0").is_ok());
        assert!(check_git_version("git version 3.0.0").is_ok());
        let (code, message, _) = precondition(check_git_version("git version 2.37.9").unwrap_err());
        assert_eq!(code, GIT_TOO_OLD);
        assert!(message.contains("needs git 2.38 or newer"), "{message}");
        assert!(message.contains("git version 2.37.9"), "{message}");
    }
}
