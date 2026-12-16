//! The code a spec is planned on: the commit its implementation will start
//! from, checked out in a directory of its own. The user's checkout would not
//! do: it can be on another spec's branch, half way through a merge, or have
//! changes nobody committed.
//!
//! Each spec has one directory, `<root>/<spec id>`, made for its first run,
//! moved to the base of the moment before each of the next ones
//! ([`PlanDir::checkout`]), and removed when the spec is no longer planned
//! ([`PlanDir::remove`]). It is a linked worktree of the user's repository, not
//! a clone, so that the agent CLIs take it for the same project.
//!
//! All that changes in the user's repository is that worktree's own entry
//! (`.git/worktrees/<spec id>`): `HEAD` is detached there, so no branch is
//! created, moved or held, and the checkout and its index are never written.
//! Besides commands that only read, git runs here as:
//!
//! - `worktree add --detach --no-checkout <directory> <sha>`, in the repository
//! - `checkout --force --detach <sha>`, in the directory, which is named in the
//!   command's environment: git never looks for a repository around it
//! - `worktree remove <directory>`, of that one worktree. Never `worktree
//!   prune`, which also forgets the user's worktrees that are not there at the
//!   moment, such as the ones on an unplugged drive
//!
//! They all go through `checkout_git`'s runner, with [`OWN_CONFIG`].
//!
//! Git for Windows takes a junction (a link to a folder, which pnpm and others
//! make) for a folder: it deletes and overwrites files where the link points,
//! outside the directory. So git never sees one here: [`empty`] deletes the
//! files before `worktree remove`, and [`unlink_folders`] the links before
//! `checkout`.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use tracing::{info, warn};

use super::checkout_git::{git_command, resolve_base, run_git_ok, run_until_exit, GitOutput};
use crate::error::AppError;

/// How long one git command may take to write a directory. Past it git is
/// stopped, and the run goes on without the directory.
const TIME_LIMIT: Duration = Duration::from_secs(5 * 60);

/// The configuration of every command that writes, whatever the user's is:
/// none of their hooks runs, no file watcher is left holding the directory, no
/// submodule is touched, long paths are fine (the directory's own is long), and
/// git does not turn on an extension in the repository's config.
const OWN_CONFIG: [&str; 10] = [
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "submodule.recurse=false",
    "-c",
    "core.longpaths=true",
    "-c",
    "worktree.useRelativePaths=false",
];

/// One lock per directory in use, by its path.
static LOCKS: LazyLock<Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// What a planning run reads.
#[derive(Debug)]
pub(crate) struct PlanSource {
    /// The agent's working directory: the spec's directory, or the folder in it
    /// that was registered as the repository.
    pub(crate) cwd: PathBuf,
    /// The commit checked out there.
    pub(crate) commit: String,
}

/// The directory of one spec, locked: nothing else moves or removes it until
/// this is dropped. A run holds it until its agent is tracked.
#[derive(Debug)]
pub(crate) struct PlanDir {
    path: PathBuf,
    _lock: tokio::sync::OwnedMutexGuard<()>,
}

impl PlanDir {
    /// Waits for the directory of `spec_id` under `root`. Refuses a name that is
    /// not a spec's id, so nothing below touches what is not ours: anything out
    /// of `root`, or a folder of the user's in it.
    pub(crate) async fn lock(root: &Path, spec_id: &str) -> Result<Self, AppError> {
        // As `create_spec` writes them.
        if !uuid::Uuid::parse_str(spec_id).is_ok_and(|id| id.to_string() == spec_id) {
            return Err(AppError::Validation(format!("Invalid spec id: {spec_id:?}")));
        }
        // Git would take a relative path from the repository's folder.
        let path = std::path::absolute(root)
            .map_err(|e| AppError::Internal(anyhow::anyhow!("Could not find the planning directories: {e}")))?
            .join(spec_id);
        let lock = {
            let mut locks = LOCKS.lock().unwrap_or_else(PoisonError::into_inner);
            // The ones nobody holds or waits for.
            locks.retain(|_, lock| Arc::strong_count(lock) > 1);
            Arc::clone(locks.entry(path.clone()).or_default())
        };
        Ok(Self { path, _lock: lock.lock_owned().await })
    }

    /// Checks out in the directory the commit that the implementation of a spec
    /// of `repo` would start from now: the one `branch`, the repository's default
    /// branch, is at (see [`resolve_base`]). Changes to tracked files left there
    /// are lost.
    ///
    /// A directory that git can't use is made again: one deleted by hand, cut
    /// half way, or of a repository that was moved or replaced.
    pub(crate) async fn checkout(&self, repo: &Path, branch: &str) -> Result<PlanSource, AppError> {
        let commit = resolve_base(repo, branch).await?;
        let what = "Could not find the repository's folder";
        let folder = run_git_ok(repo, &["rev-parse", "--show-prefix"], what).await?.line();

        if !self.reuse(repo, &commit).await {
            self.delete().await?;
            self.add(repo, &commit).await?;
            self.move_to(&commit).await?;
        }

        // Collected for the system's own separators: git writes `a/b/`.
        let cwd: PathBuf = self.path.join(&folder).components().collect();
        if !cwd.is_dir() {
            return Err(AppError::Validation(format!("The folder {folder} is not in {branch}.")));
        }
        Ok(PlanSource { cwd, commit })
    }

    /// Removes the directory and its entry in the repository it belongs to. Best
    /// effort: what can't be deleted now (Windows: a file still open) is logged
    /// and left.
    pub(crate) async fn remove(&self) {
        if let Err(e) = self.delete().await {
            warn!(path = %self.path.display(), error = %e, "Could not remove a planning directory");
        }
    }

    /// [`Self::remove`], with the reason when the directory is still there. Its
    /// `.git` goes last, so one that keeps some files is still a worktree: the
    /// next run can go on with it, and the next try can find its repository.
    async fn delete(&self) -> Result<(), AppError> {
        if let Ok(common_dir) = self.common_dir().await {
            self.on_disk(empty).await?;
            let path = self.path.to_string_lossy();
            // Twice: also when a killed `worktree add` left it locked.
            let mut command = own_command(&common_dir, &["worktree", "remove", "--force", "--force", &path]);
            command.env("GIT_DIR", &common_dir);
            if let Err(e) = run(command, "worktree remove").await {
                warn!(path = %self.path.display(), error = %e, "Git could not remove a planning directory");
            }
        }
        self.on_disk(|dir| match std::fs::remove_dir_all(dir) {
            Err(e) if std::fs::symlink_metadata(dir).is_ok() => Err(e),
            _ => Ok(()),
        })
        .await
    }

    /// Runs `work`, which deletes files in the directory and can take a while.
    async fn on_disk(&self, work: fn(&Path) -> std::io::Result<()>) -> Result<(), AppError> {
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || work(&path))
            .await?
            .map_err(|e| AppError::Internal(anyhow::anyhow!("Could not delete files of an earlier run: {e}")))
    }

    /// Moves the directory to `commit` if it is a worktree of `repo` already.
    /// `false` when it has to be made.
    async fn reuse(&self, repo: &Path, commit: &str) -> bool {
        if !self.is_worktree() {
            return false;
        }
        let moved = async {
            let (theirs, ours) = (common_dir(git_command(repo, &COMMON_DIR)).await?, self.common_dir().await?);
            if !same_path(&theirs, &ours) {
                return Err(AppError::Validation("It belongs to another repository".to_string()));
            }
            self.on_disk(unlink_folders).await?;
            self.move_to(commit).await
        }
        .await;
        if let Err(e) = &moved {
            info!(path = %self.path.display(), reason = %e, "Making a planning directory again");
        }
        moved.is_ok()
    }

    /// Makes the directory, still without files, as a worktree of `repo`. Over
    /// an entry of this same path whose directory is gone, locked or not (the
    /// two `--force`).
    async fn add(&self, repo: &Path, commit: &str) -> Result<(), AppError> {
        // The data directory can be in a repository of the user's: there, none of
        // this is for `git status` to list or `git add` to take.
        let root = self.path.parent().unwrap_or(&self.path);
        let gitignore = std::fs::create_dir_all(root).and_then(|()| std::fs::File::create_new(root.join(".gitignore")));
        match gitignore.and_then(|mut file| file.write_all(b"*\n")) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => {
                warn!(path = %root.display(), error = %e, "Could not write the planning directories' .gitignore");
            }
            _ => {}
        }
        let path = self.path.to_string_lossy();
        let args = ["worktree", "add", "--quiet", "--force", "--force", "--detach", "--no-checkout", &path, commit];
        run(own_command(repo, &args), "worktree add").await.map(drop)
    }

    /// Puts `commit`'s files in the directory, which must be a worktree.
    async fn move_to(&self, commit: &str) -> Result<(), AppError> {
        let command = self.inside(own_command(&self.path, &["checkout", "--quiet", "--force", "--detach", commit]));
        run(command, "checkout").await.map(drop)
    }

    /// Whether the directory is there, as `worktree add` leaves it. A link to
    /// another place is not.
    fn is_worktree(&self) -> bool {
        std::fs::symlink_metadata(&self.path).is_ok_and(|dir| dir.is_dir()) && self.path.join(".git").is_file()
    }

    /// The `.git` directory of the repository this is a worktree of. An error
    /// when its `.git` file names something else than its own entry there: git
    /// would take this directory for the user's checkout, or for another
    /// worktree of theirs, and write that one's `HEAD` and index.
    async fn common_dir(&self) -> Result<PathBuf, AppError> {
        if !self.is_worktree() {
            return Err(AppError::Validation("It is not a worktree".to_string()));
        }
        let entry = self.inside(git_command(&self.path, &["rev-parse", "--absolute-git-dir"]));
        let entry = PathBuf::from(run(entry, "rev-parse").await?.line());
        // Where git wrote the path of the `.git` file it made the entry for.
        let is_ours = std::fs::read_to_string(entry.join("gitdir"))
            .is_ok_and(|file| same_path(&entry.join(file.trim_end()), &self.path.join(".git")));
        if !is_ours {
            return Err(AppError::Validation("Its .git is not its own".to_string()));
        }
        common_dir(self.inside(git_command(&self.path, &COMMON_DIR))).await
    }

    /// `command` for this worktree and no other: without its `.git` git fails,
    /// instead of looking for a repository in the directories above.
    fn inside(&self, mut command: std::process::Command) -> std::process::Command {
        command.env("GIT_DIR", self.path.join(".git")).env("GIT_WORK_TREE", &self.path);
        command
    }
}

/// Whether both are there and are the same file or folder.
fn same_path(a: &Path, b: &Path) -> bool {
    matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

/// What is in the folder `dir`; an error when it is a link to one. Listed by its
/// canonical path: with any other, Windows looks for a name such as `nul` or
/// `a.`, which Git Bash can make, in another place.
fn entries(dir: &Path) -> std::io::Result<std::fs::ReadDir> {
    if !std::fs::symlink_metadata(dir)?.is_dir() {
        return Err(std::io::ErrorKind::NotADirectory.into());
    }
    std::fs::read_dir(std::fs::canonicalize(dir)?)
}

/// Deletes all in `dir`, the directory of a spec, but its `.git`. Of a link,
/// only the link: the standard library follows none.
fn empty(dir: &Path) -> std::io::Result<()> {
    for entry in entries(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(&path)?;
        } else if entry.file_name() != ".git" {
            // Windows deletes a link to a folder as it does a folder, and
            // `remove_dir` would leave a read-only one.
            std::fs::remove_file(&path).or_else(|e| std::fs::remove_dir_all(&path).map_err(|_| e))?;
        }
    }
    Ok(())
}

/// Deletes the links to folders under `dir`, and nothing they point to. The ones
/// that are the repository's, git makes again.
#[cfg(windows)]
fn unlink_folders(dir: &Path) -> std::io::Result<()> {
    use std::os::windows::fs::FileTypeExt;
    for entry in entries(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_symlink_dir() {
            // Only the link, as in `empty`.
            std::fs::remove_dir_all(entry.path())?;
        } else if kind.is_dir() {
            unlink_folders(&entry.path())?;
        }
    }
    Ok(())
}

/// Elsewhere git knows a link when it sees one.
#[cfg(not(windows))]
fn unlink_folders(_: &Path) -> std::io::Result<()> {
    Ok(())
}

/// The names in `root`, a spec's or not ([`PlanDir::lock`] refuses the others).
pub(crate) fn spec_ids(root: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(root) else { return vec![] };
    entries.flatten().filter_map(|entry| entry.file_name().into_string().ok()).collect()
}

const COMMON_DIR: [&str; 3] = ["rev-parse", "--path-format=absolute", "--git-common-dir"];

/// Runs a [`COMMON_DIR`] command.
async fn common_dir(command: std::process::Command) -> Result<PathBuf, AppError> {
    Ok(PathBuf::from(run(command, "rev-parse").await?.line()))
}

/// The git command for `args` in `folder`, with [`OWN_CONFIG`] and without
/// downloading large files (LFS), which no plan needs.
fn own_command(folder: &Path, args: &[&str]) -> std::process::Command {
    let mut command = git_command(folder, &[&OWN_CONFIG, args].concat());
    command.env("GIT_LFS_SKIP_SMUDGE", "1");
    command
}

/// Runs `command`, named `what`, for at most [`TIME_LIMIT`].
async fn run(command: std::process::Command, what: &str) -> Result<GitOutput, AppError> {
    match run_until_exit(command, what, None, Some(TIME_LIMIT)).await? {
        Some(output) if output.ok() => Ok(output),
        Some(output) => Err(output.failure(&format!("git {what} failed"))),
        None => Err(AppError::Internal(anyhow::anyhow!(
            "git {what} took more than {} minutes",
            TIME_LIMIT.as_secs() / 60
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::checkout_git::test_support::{leave_work, state, tip, TestRepo};

    const ID: &str = "0b7e4c1a-5d2f-4c3b-9a8e-1f2d3c4b5a69";

    /// Where the specs of a test are planned: a fresh directory under the OS
    /// temp dir, removed on drop.
    struct Root(PathBuf);

    impl Root {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!("agent-board-plan-test-{}", uuid::Uuid::new_v4())))
        }

        async fn lock(&self) -> PlanDir {
            PlanDir::lock(&self.0, ID).await.unwrap()
        }

        async fn checkout(&self, repo: &TestRepo) -> PlanSource {
            self.lock().await.checkout(repo.path(), "main").await.unwrap()
        }

        fn dir(&self) -> PathBuf {
            self.0.join(ID)
        }

        fn read(&self, rel: &str) -> Option<String> {
            std::fs::read_to_string(self.dir().join(rel)).ok()
        }
    }

    /// A folder that is not ours, with a file, for links to point to.
    fn outside() -> Root {
        let outside = Root::new();
        std::fs::create_dir_all(&outside.0).unwrap();
        std::fs::write(outside.0.join("a.txt"), "theirs").unwrap();
        outside
    }

    fn assert_untouched(outside: &Root, what: &str) {
        assert_eq!(read_dir(&outside.0), vec!["a.txt"], "{what}");
        assert_eq!(std::fs::read_to_string(outside.0.join("a.txt")).unwrap(), "theirs", "{what}");
    }

    /// Makes `link` a link to the folder `target`: on Windows a junction, which
    /// needs no permission and which git takes for a folder.
    fn link_folder(link: &Path, target: &Path) {
        #[cfg(windows)]
        {
            let mut mklink = std::process::Command::new("cmd");
            // `mklink` takes a `/` for a switch.
            let link: PathBuf = link.components().collect();
            let made = mklink.args(["/C", "mklink", "/J"]).args([&link, target]).output().unwrap();
            assert!(made.status.success(), "{made:?}");
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
    }

    impl Drop for Root {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// `repo`'s worktrees other than its checkout, by the last part of their path.
    fn worktrees(repo: &TestRepo) -> Vec<String> {
        repo.git(&["worktree", "list", "--porcelain"])
            .lines()
            .filter_map(|line| line.strip_prefix("worktree "))
            .skip(1)
            .map(|path| path.rsplit('/').next().unwrap().to_string())
            .collect()
    }

    /// `main` has `a.txt`; the checkout is on another branch, with a commit of
    /// its own and work of every kind.
    fn repo_on_another_branch() -> TestRepo {
        let repo = TestRepo::new();
        repo.write("a.txt", "main\n");
        repo.commit("Add a");
        repo.git(&["switch", "-q", "-c", "spec/other"]);
        repo.write("a.txt", "other\n");
        repo.write("other.txt", "other\n");
        repo.commit("Other");
        leave_work(&repo);
        repo
    }

    #[tokio::test]
    async fn the_base_is_checked_out_and_the_users_checkout_is_left_alone() {
        let (repo, root) = (repo_on_another_branch(), Root::new());
        for hook in ["post-checkout", "post-index-change", "reference-transaction"] {
            repo.hook(hook, "touch \"$(git rev-parse --git-common-dir)/a-hook-ran\"\n");
        }
        let before = {
            // The hooks see `state`'s own commands too.
            let before = state(&repo);
            let _ = std::fs::remove_file(repo.path().join(".git/a-hook-ran"));
            before
        };

        let source = root.checkout(&repo).await;

        assert!(!repo.path().join(".git/a-hook-ran").exists(), "a hook of the user's ran");
        assert_eq!(source.commit, tip(&repo, "main"));
        assert_eq!(source.cwd, root.dir());
        assert_eq!(root.read("a.txt").as_deref(), Some("main\n"));
        for absent in ["other.txt", "staged.txt", "untracked.txt"] {
            assert_eq!(root.read(absent), None, "{absent}");
        }
        assert_eq!(state(&repo), before);
        // Detached: it holds no branch.
        let head = std::fs::read_to_string(repo.path().join(".git/worktrees").join(ID).join("HEAD")).unwrap();
        assert_eq!(head.trim(), source.commit);
    }

    #[tokio::test]
    async fn the_next_run_moves_the_same_directory_to_the_new_base() {
        let (repo, root) = (TestRepo::new(), Root::new());
        repo.write("old.txt", "old\n");
        repo.commit("Old");
        root.checkout(&repo).await;
        // Not git's: it would be gone if the directory was made again.
        std::fs::write(root.dir().join("kept.txt"), "").unwrap();
        std::fs::write(root.dir().join("README.md"), "changed").unwrap();

        std::fs::remove_file(repo.path().join("old.txt")).unwrap();
        repo.write("new.txt", "new\n");
        let moved = repo.commit("New");
        let source = root.checkout(&repo).await;

        assert_eq!(source.commit, moved);
        assert_eq!(root.read("new.txt").as_deref(), Some("new\n"));
        assert_eq!(root.read("old.txt"), None);
        assert_eq!(root.read("README.md").as_deref(), Some("# Test repo\n"));
        assert!(root.read("kept.txt").is_some());
        assert_eq!(worktrees(&repo), vec![ID]);
    }

    #[tokio::test]
    async fn a_branch_checked_out_in_the_directory_is_not_moved() {
        let (repo, root) = (TestRepo::new(), Root::new());
        root.checkout(&repo).await;
        // Somebody opened the directory and switched to a branch there.
        repo.git(&["branch", "mine"]);
        let mine = tip(&repo, "mine");
        repo.git(&["-C", root.dir().to_str().unwrap(), "switch", "-q", "mine"]);
        let moved = repo.commit("New");

        assert_eq!(root.checkout(&repo).await.commit, moved);

        assert_eq!(tip(&repo, "mine"), mine);
    }

    #[tokio::test]
    async fn the_base_can_be_only_on_origin() {
        let (repo, root) = (repo_on_another_branch(), Root::new());
        let main = tip(&repo, "main");
        repo.git(&["update-ref", "refs/remotes/origin/main", &main]);
        repo.git(&["branch", "-q", "-D", "main"]);

        assert_eq!(root.checkout(&repo).await.commit, main);
        assert_eq!(root.read("a.txt").as_deref(), Some("main\n"));
    }

    #[tokio::test]
    async fn an_unknown_base_makes_nothing() {
        let (repo, root) = (TestRepo::new(), Root::new());

        let error = root.lock().await.checkout(repo.path(), "develop").await.unwrap_err();

        assert!(
            matches!(&error, AppError::Validation(m) if m == "Base branch develop not found locally or as origin/develop."),
            "{error:?}"
        );
        assert!(!root.dir().exists());
        assert!(worktrees(&repo).is_empty());
    }

    #[tokio::test]
    async fn a_directory_git_cannot_use_is_made_again() {
        type Damage = fn(&TestRepo, &Path);
        let damages: [(&str, Damage); 5] = [
            ("deleted by hand", |_, dir| std::fs::remove_dir_all(dir).unwrap()),
            ("without its .git", |_, dir| std::fs::remove_file(dir.join(".git")).unwrap()),
            ("forgotten by the repository", |repo, _| {
                std::fs::remove_dir_all(repo.path().join(".git/worktrees").join(ID)).unwrap()
            }),
            ("cut while it was written", |repo, _| repo.write(&format!(".git/worktrees/{ID}/index.lock"), "")),
            ("cut while it was added", |repo, dir| {
                repo.write(&format!(".git/worktrees/{ID}/locked"), "initializing");
                std::fs::remove_dir_all(dir).unwrap();
            }),
        ];
        for (what, damage) in damages {
            let (repo, root) = (repo_on_another_branch(), Root::new());
            root.checkout(&repo).await;
            let before = state(&repo);
            damage(&repo, &root.dir());

            let source = root.checkout(&repo).await;

            assert_eq!(source.commit, tip(&repo, "main"), "{what}");
            assert_eq!(root.read("a.txt").as_deref(), Some("main\n"), "{what}");
            assert_eq!(worktrees(&repo), vec![ID], "{what}");
            assert_eq!(state(&repo), before, "{what}");
        }
    }

    #[tokio::test]
    async fn a_directory_of_another_repository_is_made_again() {
        let (old, new, root) = (TestRepo::new(), TestRepo::new(), Root::new());
        root.checkout(&old).await;
        new.write("new.txt", "new\n");
        let main = new.commit("New");

        assert_eq!(root.checkout(&new).await.commit, main);

        assert_eq!(root.read("new.txt").as_deref(), Some("new\n"));
        assert!(worktrees(&old).is_empty());
        assert_eq!(worktrees(&new), vec![ID]);
    }

    /// With the `.git` of the user's checkout, or of another worktree of theirs,
    /// git takes the directory for that one: it would detach its `HEAD` and write
    /// its index.
    #[tokio::test]
    async fn a_directory_with_the_git_file_of_a_users_checkout_is_made_again() {
        for (what, entry) in [("the checkout", ""), ("another worktree", "/worktrees/theirs")] {
            for remove in [false, true] {
                let (repo, root) = (repo_on_another_branch(), Root::new());
                let theirs = root.0.join("theirs");
                let git = |args: &[&str]| repo.git(&[&["-C", theirs.to_str().unwrap()], args].concat());
                repo.git(&["worktree", "add", "-q", "-b", "theirs", theirs.to_str().unwrap()]);
                std::fs::write(theirs.join("a.txt"), "staged\n").unwrap();
                git(&["add", "a.txt"]);
                std::fs::write(theirs.join("untracked.txt"), "untracked\n").unwrap();
                root.checkout(&repo).await;
                let git_dir = repo.path().join(".git").to_string_lossy().replace('\\', "/");
                std::fs::write(root.dir().join(".git"), format!("gitdir: {git_dir}{entry}\n")).unwrap();
                let state = || {
                    let files = read_dir(&theirs).into_iter().map(|name| {
                        let content = std::fs::read_to_string(theirs.join(&name)).unwrap();
                        format!("{name}: {content}")
                    });
                    let theirs = [git(&["symbolic-ref", "HEAD"]), git(&["status", "--porcelain"]), git(&["ls-files", "--stage"])];
                    [state(&repo), theirs.into_iter().chain(files).collect()]
                };
                let before = state();

                if remove {
                    root.lock().await.remove().await;
                    assert!(!root.dir().exists(), "{what}");
                } else {
                    assert_eq!(root.checkout(&repo).await.commit, tip(&repo, "main"), "{what}");
                    assert_eq!(root.read("a.txt").as_deref(), Some("main\n"), "{what}");
                    let mut all = worktrees(&repo);
                    all.sort();
                    assert_eq!(all, vec![ID, "theirs"], "{what}");
                }

                assert_eq!(state(), before, "{what}, remove: {remove}");
            }
        }
    }

    /// The data directory can be inside a repository with the user's work: a
    /// directory there that lost its `.git` must not be taken for that repository.
    #[tokio::test]
    async fn a_repository_around_the_directory_is_never_touched() {
        let around = repo_on_another_branch();
        let root = Root(around.path().join("data/spec-worktrees"));
        let repo = TestRepo::new();
        std::fs::create_dir_all(root.dir()).unwrap();
        std::fs::write(root.dir().join("left.txt"), "").unwrap();
        let before = [read_dir(around.path()), vec![around.git(&["diff", "HEAD"]), around.git(&["worktree", "list"])]];

        let dir = root.lock().await;
        dir.checkout(repo.path(), "main").await.unwrap();
        assert!(!around.git(&["status", "--porcelain"]).contains("data/"), "it would be committed with the rest");
        assert_eq!(root.read("left.txt"), None);
        assert!(root.read("README.md").is_some());
        std::fs::remove_file(root.dir().join(".git")).unwrap();
        dir.remove().await;

        assert!(!root.dir().exists());
        let after = [read_dir(around.path()), vec![around.git(&["diff", "HEAD"]), around.git(&["worktree", "list"])]];
        assert_eq!(after, before);
    }

    fn read_dir(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> =
            std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    #[tokio::test]
    async fn remove_takes_only_the_specs_directory_and_its_entry() {
        let (repo, root) = (repo_on_another_branch(), Root::new());
        // The user's own worktrees: one is there, the other is on a drive that isn't.
        let (here, away) = (root.0.join("users-here"), root.0.join("users-away"));
        repo.git(&["worktree", "add", "-q", "--detach", here.to_str().unwrap()]);
        repo.git(&["worktree", "add", "-q", "--detach", away.to_str().unwrap()]);
        std::fs::remove_dir_all(&away).unwrap();
        root.checkout(&repo).await;
        let before = state(&repo);

        root.lock().await.remove().await;

        assert!(!root.dir().exists());
        assert!(here.join("README.md").exists());
        let mut left = worktrees(&repo);
        left.sort();
        assert_eq!(left, vec!["users-away", "users-here"]);
        assert_eq!(state(&repo), before);
        // Nothing to remove is fine too.
        root.lock().await.remove().await;
    }

    #[tokio::test]
    async fn removing_the_directory_leaves_what_its_links_point_to() {
        for what in ["a worktree", "without its .git"] {
            let (repo, root, outside) = (TestRepo::new(), Root::new(), outside());
            repo.write("src/a.txt", "main\n");
            repo.commit("Add a");
            root.checkout(&repo).await;
            link_folder(&root.dir().join("top"), &outside.0);
            link_folder(&root.dir().join("src/nested"), &outside.0);
            if what != "a worktree" {
                std::fs::remove_file(root.dir().join(".git")).unwrap();
            }

            root.lock().await.remove().await;

            assert!(!root.dir().exists(), "{what}");
            assert_untouched(&outside, what);
        }

        let (root, outside) = (Root::new(), outside());
        std::fs::create_dir_all(&root.0).unwrap();
        link_folder(&root.dir(), &outside.0);
        root.lock().await.remove().await;
        assert!(!root.dir().exists());
        assert_untouched(&outside, "the directory is a link itself");
    }

    /// The directory can be swapped for a link after [`PlanDir::is_worktree`].
    #[test]
    fn nothing_is_deleted_when_the_directory_is_a_link() {
        let (root, linked, outside) = (Root::new(), Root::new(), outside());
        std::fs::create_dir_all(&root.0).unwrap();
        std::fs::create_dir_all(&linked.0).unwrap();
        std::fs::write(linked.0.join("a.txt"), "").unwrap();
        link_folder(&linked.0.join("link"), &outside.0);
        link_folder(&root.dir(), &linked.0);

        assert!(empty(&root.dir()).is_err());
        #[cfg(windows)]
        assert!(unlink_folders(&root.dir()).is_err());

        assert_eq!(read_dir(&linked.0), vec!["a.txt", "link"]);
    }

    /// Names that Windows reserves or cuts (Git Bash makes a file `nul` for
    /// `2>nul`), and what is read-only.
    #[cfg(windows)]
    #[tokio::test]
    async fn what_windows_deletes_only_in_its_own_way_is_removed_too() {
        fn read_only(path: &Path) {
            let mut permissions = std::fs::symlink_metadata(path).unwrap().permissions();
            permissions.set_readonly(true);
            std::fs::set_permissions(path, permissions).unwrap();
            assert!(std::fs::symlink_metadata(path).unwrap().permissions().readonly());
        }
        type Leave = fn(&Path, &Path);
        let left: [(&str, Leave); 6] = [
            ("nul", |dir, _| std::fs::write(std::fs::canonicalize(dir).unwrap().join("nul"), "").unwrap()),
            ("a dot at the end", |dir, _| std::fs::write(std::fs::canonicalize(dir).unwrap().join("a."), "").unwrap()),
            ("a space at the end", |dir, _| std::fs::write(std::fs::canonicalize(dir).unwrap().join("a "), "").unwrap()),
            ("a folder with such a name", |dir, outside| {
                let folder = std::fs::canonicalize(dir).unwrap().join("a.");
                std::fs::create_dir(&folder).unwrap();
                std::fs::write(folder.join("nul"), "").unwrap();
                link_folder(&dir.join("link"), outside);
                std::fs::rename(dir.join("link"), folder.join("link")).unwrap();
            }),
            ("a read-only file", |dir, _| {
                std::fs::write(dir.join("a"), "").unwrap();
                read_only(&dir.join("a"));
            }),
            ("a read-only link", |dir, outside| {
                link_folder(&dir.join("link"), outside);
                read_only(&dir.join("link"));
            }),
        ];
        for (what, leave) in left {
            for next in ["removed", "used again", "made again"] {
                let (repo, root, outside) = (TestRepo::new(), Root::new(), outside());
                root.checkout(&repo).await;
                leave(&root.dir(), &outside.0);

                if next == "made again" {
                    repo.write(&format!(".git/worktrees/{ID}/index.lock"), "");
                    root.checkout(&repo).await;
                    assert_eq!(read_dir(&root.dir()), vec![".git", "README.md"], "{what}");
                } else if next == "used again" {
                    root.checkout(&repo).await;
                }
                root.lock().await.remove().await;

                assert!(!root.dir().exists(), "{what}, {next}");
                assert!(worktrees(&repo).is_empty(), "{what}, {next}");
                assert_untouched(&outside, what);
            }
        }
    }

    #[tokio::test]
    async fn a_gitignore_of_the_users_is_kept() {
        let (repo, root) = (TestRepo::new(), Root::new());
        std::fs::create_dir_all(&root.0).unwrap();
        std::fs::write(root.0.join(".gitignore"), "node_modules\n").unwrap();

        root.checkout(&repo).await;

        assert_eq!(std::fs::read_to_string(root.0.join(".gitignore")).unwrap(), "node_modules\n");
    }

    /// `git checkout --force` on Windows writes to, and deletes from, the folder
    /// that a junction in its way points to.
    #[tokio::test]
    async fn the_next_run_changes_nothing_through_a_link() {
        let (repo, root, outside) = (TestRepo::new(), Root::new(), outside());
        for file in ["changed/a.txt", "gone/a.txt", "file"] {
            repo.write(file, "one\n");
        }
        repo.commit("One");
        root.checkout(&repo).await;
        std::fs::remove_file(repo.path().join("gone/a.txt")).unwrap();
        for file in ["changed/a.txt", "new/a.txt", "file"] {
            repo.write(file, "two\n");
        }
        repo.commit("Two");
        let dir = root.dir();
        std::fs::remove_dir_all(dir.join("changed")).unwrap();
        std::fs::remove_dir_all(dir.join("gone")).unwrap();
        std::fs::remove_file(dir.join("file")).unwrap();
        for link in ["changed", "gone", "new", "file"] {
            link_folder(&dir.join(link), &outside.0);
        }

        root.checkout(&repo).await;

        assert_untouched(&outside, "after a checkout");
        for file in ["changed/a.txt", "new/a.txt", "file"] {
            assert_eq!(root.read(file).as_deref(), Some("two\n"), "{file}");
        }
        assert_eq!(root.read("gone/a.txt"), None);
    }

    #[tokio::test]
    async fn only_a_spec_id_is_a_directory_of_ours() {
        let root = Root::new();
        let not_ids = [
            "", ".", "..", "../x", "a/b", "a\\b", "C:", "C:\\x", "/x", "a.b", "a b", "é", ".gitignore",
            // A plain name, as a folder of the user's can have, and an id written in another way.
            "feature-x",
            "0B7E4C1A-5D2F-4C3B-9A8E-1F2D3C4B5A69",
            "0b7e4c1a5d2f4c3b9a8e1f2d3c4b5a69",
            "{0b7e4c1a-5d2f-4c3b-9a8e-1f2d3c4b5a69}",
        ];
        for id in not_ids {
            assert!(matches!(PlanDir::lock(&root.0, id).await, Err(AppError::Validation(_))), "{id:?}");
        }
        let dir = PlanDir::lock(&root.0, &uuid::Uuid::new_v4().to_string()).await.unwrap();
        assert_eq!(dir.path.parent(), Some(root.0.as_path()));
    }

    #[tokio::test]
    async fn a_repository_registered_by_a_folder_is_read_from_that_folder() {
        let (repo, root) = (TestRepo::new(), Root::new());
        repo.write("apps/web/index.ts", "main\n");
        repo.commit("Add web");
        repo.write("apps/new/index.ts", "not committed\n");

        let source = root.lock().await.checkout(&repo.path().join("apps/web"), "main").await.unwrap();
        assert_eq!(source.cwd, root.dir().join("apps").join("web"));
        assert!(source.cwd.join("index.ts").exists());

        let error = root.lock().await.checkout(&repo.path().join("apps/new"), "main").await.unwrap_err();
        assert!(matches!(&error, AppError::Validation(m) if m == "The folder apps/new/ is not in main."), "{error:?}");
    }

    #[tokio::test]
    async fn a_directory_is_locked_until_dropped_and_others_are_not() {
        let root = Root::new();
        let held = root.lock().await;
        let soon = Duration::from_millis(100);

        let another = uuid::Uuid::new_v4().to_string();
        assert!(tokio::time::timeout(soon, PlanDir::lock(&root.0, &another)).await.is_ok());
        assert!(tokio::time::timeout(soon, root.lock()).await.is_err());
        drop(held);
        assert!(tokio::time::timeout(soon, root.lock()).await.is_ok());
    }

    #[tokio::test]
    async fn specs_of_one_repository_are_checked_out_at_once() {
        let (repo, root) = (repo_on_another_branch(), Root::new());
        let checkout = || {
            let (root, repo, id) = (root.0.clone(), repo.path().to_path_buf(), uuid::Uuid::new_v4().to_string());
            async move { PlanDir::lock(&root, &id).await.unwrap().checkout(&repo, "main").await.unwrap() }
        };

        let sources = tokio::join!(checkout(), checkout(), checkout());

        for source in [sources.0, sources.1, sources.2] {
            assert_eq!(std::fs::read_to_string(source.cwd.join("a.txt")).unwrap(), "main\n");
        }
        assert_eq!(worktrees(&repo).len(), 3);
    }

    /// Windows does not delete a file that is open without sharing deletes, as
    /// an antivirus or an editor can have it.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_file_in_use_fails_nothing() {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        let (repo, root) = (TestRepo::new(), Root::new());
        root.checkout(&repo).await;
        let open =
            std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(root.dir().join("README.md")).unwrap();

        root.lock().await.remove().await;
        assert!(root.dir().exists());
        // What was left is still a worktree, which the next run puts right.
        root.checkout(&repo).await;

        drop(open);
        root.lock().await.remove().await;
        assert!(!root.dir().exists());
        root.checkout(&repo).await;
        assert!(root.read("README.md").is_some());
        assert_eq!(worktrees(&repo), vec![ID]);
    }
}
