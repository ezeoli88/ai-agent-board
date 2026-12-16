//! The merge of the base branch into a spec branch, in the user's own checkout
//! (see `routes::spec_conflicts`).
//!
//! Every git command goes through [`super::checkout_git`], whose list of allowed
//! commands and rules hold here too: nothing discards a file, and a merge in
//! progress is only the user's to give up.

use std::path::Path;

use super::checkout_git::{
    ensure_merging, ensure_on_branch, git_command, guarded_commit, merge_head, parse_name_status_z, read_status,
    reject_option_like, run_command, run_git, run_git_ok, split_z, StatusEntry, COMMITTER_EMAIL, COMMIT_NAME,
};
use crate::error::AppError;

/// Files of the merge in progress are not resolved.
pub(crate) const CONFLICTS_LEFT: &str = "CONFLICTS_LEFT";
/// The merge in progress has changes that nobody staged.
pub(crate) const UNSTAGED_FILES: &str = "UNSTAGED_FILES";

/// What merging two commits would give ([`preview_merge`]).
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct MergePreview {
    /// Whether git can do the whole merge. `conflicts` does not say it: git
    /// names no file for some conflicts, such as a folder one side split in two
    /// while the other added a file to it.
    pub(crate) clean: bool,
    /// The merged files. A conflicted one has git's markers, if it gets any.
    pub(crate) tree: String,
    /// The paths with conflicts.
    pub(crate) conflicts: Vec<String>,
}

/// What is left to do in the merge in progress ([`merge_leftovers`]).
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct MergeLeftovers {
    /// Not resolved, or git can't tell: the user has to resolve and stage them.
    pub(crate) conflicts: Vec<String>,
    /// Other changes nobody staged, so they may not be part of the merge.
    pub(crate) unstaged: Vec<String>,
    /// Resolved on disk: [`commit_merge`] stages them.
    pub(crate) to_stage: Vec<String>,
}

impl MergeLeftovers {
    /// Refuses a merge with anything left but `to_stage`, naming the files. A
    /// file that must keep lines that look like markers never counts as
    /// resolved: the user commits that merge.
    pub(crate) fn ensure_resolved(&self) -> Result<(), AppError> {
        let (code, message, files) = if !self.conflicts.is_empty() {
            let message = "Some files still have conflicts. Remove the conflict markers, and stage the files that got none (deleted on one side, binary), then click Conflicts resolved again. If a file must keep lines that look like markers, commit the merge in VS Code first.";
            (CONFLICTS_LEFT, message, &self.conflicts)
        } else if !self.unstaged.is_empty() {
            let message = "Some changes are not staged, so they may not be part of the merge. Stage the ones that belong to it and move the rest out of the checkout, then click Conflicts resolved again.";
            (UNSTAGED_FILES, message, &self.unstaged)
        } else {
            return Ok(());
        };
        Err(AppError::Precondition { code, message: message.to_string(), files: files.clone() })
    }
}

/// Merges the commits `ours` and `theirs` in memory. It only writes objects to
/// the repository: the checkout, the index and every ref stay as they are.
/// Needs git 2.38; fails with an older one, and when the two have no history in
/// common.
pub(crate) async fn preview_merge(repo: &Path, ours: &str, theirs: &str) -> Result<MergePreview, AppError> {
    reject_option_like("commit", ours)?;
    reject_option_like("commit", theirs)?;
    let output = run_git(
        repo,
        &["merge-tree", "--write-tree", "--name-only", "--no-messages", "-z", ours, theirs],
    )
    .await?;
    let mut fields = split_z(&output.stdout).into_iter();
    match (output.code, fields.next()) {
        // 1 is a merge with conflicts, anything else one git could not do.
        (Some(code @ (0 | 1)), Some(tree)) => {
            Ok(MergePreview { clean: code == 0, tree, conflicts: fields.collect() })
        }
        _ => Err(output.failure("Could not look for conflicts")),
    }
}

/// What is on disk where merging `tree` (a [`MergePreview::tree`]) into `HEAD`
/// would write, without git tracking it. `git merge` refuses to replace an
/// untracked file, but replaces an ignored one without a word, also when it
/// needs a folder where the file is or a file where the folder is. For a
/// checkout with no uncommitted changes, where only ignored files are untracked.
pub(crate) async fn ignored_in_the_way(repo: &Path, tree: &str) -> Result<Vec<String>, AppError> {
    reject_option_like("tree", tree)?;
    let output = run_git_ok(
        repo,
        &["diff", "--name-status", "-z", "--no-renames", "HEAD", tree, "--"],
        "Could not list the files the merge adds",
    )
    .await?;
    let changes = parse_name_status_z(&output.stdout)?;
    let repo = repo.to_path_buf();
    Ok(tokio::task::spawn_blocking(move || untracked_in_the_way(&repo, &changes)).await?)
}

/// [`ignored_in_the_way`] for the `changes` of the merge. Reads only the disk.
fn untracked_in_the_way(repo: &Path, changes: &[(&'static str, String)]) -> Vec<String> {
    let of = |wanted: &'static str| {
        changes.iter().filter(move |(status, _)| *status == wanted).map(|(_, path)| path.as_str())
    };
    // What git tracks at the path of a file the merge adds is a file the merge
    // removes: one that becomes a folder, is in one that becomes a file, or
    // only changes its case.
    let removed: Vec<&str> = of("deleted").collect();
    let mut found = std::collections::BTreeSet::new();
    for added in of("added") {
        // Every folder of the path, then the path itself.
        let ends = added.match_indices('/').map(|(at, _)| at).chain([added.len()]);
        for path in ends.map(|end| &added[..end]) {
            let Ok(on_disk) = std::fs::symlink_metadata(repo.join(path)) else { break };
            let in_the_way = if !on_disk.is_dir() {
                !is_same_file_as_any(repo, path, &removed)
            } else {
                path == added && has_other_files(repo, path, &removed)
            };
            if in_the_way {
                found.insert(path.to_string());
            }
            if !on_disk.is_dir() {
                break;
            }
        }
    }
    found.into_iter().collect()
}

/// Whether the folder `dir` has, at any depth, a file that is not one of
/// `known`. One that can't be read has.
fn has_other_files(repo: &Path, dir: &str, known: &[&str]) -> bool {
    let Ok(entries) = std::fs::read_dir(repo.join(dir)) else { return true };
    entries.into_iter().any(|entry| {
        let Ok(entry) = entry else { return true };
        let path = format!("{dir}/{}", entry.file_name().to_string_lossy());
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            has_other_files(repo, &path, known)
        } else {
            !is_same_file_as_any(repo, &path, known)
        }
    })
}

/// Whether the file at `path` is one of `known`, also when the two are written
/// with another case and the disk does not tell them apart (Windows, macOS).
fn is_same_file_as_any(repo: &Path, path: &str, known: &[&str]) -> bool {
    let on_disk = |path: &str| std::fs::canonicalize(repo.join(path)).ok();
    known.iter().any(|other| {
        *other == path
            || (other.to_lowercase() == path.to_lowercase()
                && on_disk(path).is_some_and(|found| on_disk(other) == Some(found)))
    })
}

/// Starts merging the commit `theirs` (a full sha) into the checkout, and stops
/// before the commit even without conflicts. From then on the merge is the
/// user's: this module never gives it up. Started again while it is in
/// progress, it changes nothing.
///
/// Git also exits with an error when there are conflicts, so what counts is
/// that the merge is in progress afterwards. Check first that nothing can be
/// lost: [`super::checkout_git::ensure_clean_on_branch`] and [`ignored_in_the_way`].
pub(crate) async fn start_merge(repo: &Path, theirs: &str) -> Result<(), AppError> {
    reject_option_like("commit", theirs)?;
    let mut merge = git_command(repo, &["merge", "--no-commit", "--no-ff", "--no-autostash", theirs]);
    // Git asks who commits before any merge, and fails when the user's config
    // does not say it. Nothing is committed here, so nobody sees this.
    merge.env("GIT_COMMITTER_NAME", COMMIT_NAME).env("GIT_COMMITTER_EMAIL", COMMITTER_EMAIL);
    let output = run_command(merge, "merge", None).await?;
    if merge_head(repo).await?.as_deref() == Some(theirs) {
        Ok(())
    } else {
        Err(output.failure("Could not start the merge"))
    }
}

/// What is left to do in the merge in progress, whose conflicts were in
/// `conflicted` ([`MergePreview::conflicts`]). Only looks.
///
/// Nothing is guessed. A file counts as resolved (`to_stage`) only when git left
/// markers in it and they are gone. Git leaves none in a file deleted on one
/// side, a binary one or one with the `-merge` attribute (often a lock file):
/// it keeps our version on disk, and staging that would drop their changes. The
/// user has to stage those.
pub(crate) async fn merge_leftovers(repo: &Path, conflicted: &[String]) -> Result<MergeLeftovers, AppError> {
    let entries = read_status(repo).await?;
    // As git left the conflicted files when the merge started.
    let mut merged = None;
    if entries.iter().any(|entry| matches!(&entry.code, b"UU" | b"AA")) {
        if let Some(theirs) = merge_head(repo).await? {
            merged = Some(preview_merge(repo, "HEAD", &theirs).await?.tree);
        }
    }

    let mut left = MergeLeftovers::default();
    for StatusEntry { code, path, from } in entries {
        let list = match &code {
            b"UU" | b"AA" if is_resolved(repo, merged.as_deref(), &path).await? => &mut left.to_stage,
            b"UU" | b"AA" | b"DD" | b"AU" | b"UD" | b"UA" | b"DU" => &mut left.conflicts,
            [_, worktree] => {
                // Staged, also under another name, with the markers in it.
                let of_conflict = conflicted.contains(&path) || from.is_some_and(|from| conflicted.contains(&from));
                if of_conflict && read_file(repo, &path).await.is_some_and(|text| has_markers(&text)) {
                    &mut left.conflicts
                } else if *worktree != b' ' {
                    &mut left.unstaged
                } else {
                    continue;
                }
            }
        };
        list.push(path);
    }
    Ok(left)
}

/// Whether the user resolved `path`, changed on both sides: git left markers in
/// it (it has them in the tree `merged`) and they are gone from the disk.
async fn is_resolved(repo: &Path, merged: Option<&str>, path: &str) -> Result<bool, AppError> {
    let (Some(merged), Some(text)) = (merged, read_file(repo, path).await) else {
        return Ok(false);
    };
    if text.contains(&0) || has_markers(&text) {
        return Ok(false);
    }
    let left_by_git = run_git(repo, &["show", &format!("{merged}:{path}")]).await?;
    Ok(left_by_git.ok() && has_markers(&left_by_git.stdout))
}

/// The content of `path` on disk. `None` when it is not there, is not a regular
/// file (a link, a submodule) or can't be read.
async fn read_file(repo: &Path, path: &str) -> Option<Vec<u8>> {
    let full = repo.join(path);
    let is_file = tokio::fs::symlink_metadata(&full).await.ok()?.is_file();
    if is_file { tokio::fs::read(&full).await.ok() } else { None }
}

/// Whether a line of `text` starts with one of git's conflict markers. `=======`
/// is not looked for: it also underlines titles.
fn has_markers(text: &[u8]) -> bool {
    text.split(|byte| *byte == b'\n')
        .any(|line| line.starts_with(b"<<<<<<< ") || line.starts_with(b">>>>>>> "))
}

/// Which of `paths` have conflict markers in `commit`. One that can't be read,
/// or is not in it, has none.
pub(crate) async fn files_with_markers(repo: &Path, commit: &str, paths: &[String]) -> Vec<String> {
    let mut marked = vec![];
    for path in paths {
        let shown = run_git(repo, &["show", &format!("{commit}:{path}")]).await;
        if shown.is_ok_and(|output| output.ok() && has_markers(&output.stdout)) {
            marked.push(path.clone());
        }
    }
    marked
}

/// Commits the merge of `theirs` in progress on `branch`, which must be at
/// `expected_head`, as Agent Board. Returns the sha of the commit, whose
/// parents are exactly those two.
///
/// `to_stage` ([`MergeLeftovers::to_stage`]) is staged first; the rest must be
/// staged already. The commit stages whatever git tracks, so the checkout is
/// looked at again right before it, and anything else left is refused
/// ([`MergeLeftovers::ensure_resolved`]). The commit is protected as
/// [`super::checkout_git::commit_all`] says, and is never made once the merge is no longer in
/// progress.
///
/// Whatever fails, nothing is lost: the merge is still in progress with the
/// user's files as they were (`to_stage` may be staged), or the commit exists
/// and the error says where.
pub(crate) async fn commit_merge(
    repo: &Path,
    branch: &str,
    expected_head: &str,
    theirs: &str,
    to_stage: &[String],
    message: &str,
) -> Result<String, AppError> {
    // Before staging: it must not touch another merge of the user's.
    ensure_on_branch(repo, branch, Some(expected_head)).await?;
    ensure_merging(repo, theirs).await?;
    stage(repo, to_stage).await?;
    merge_leftovers(repo, to_stage).await?.ensure_resolved()?;
    guarded_commit(repo, branch, expected_head, Some(theirs), message).await
}

/// Stages `paths` as they are on disk. They are names, never patterns, and go
/// through stdin: Windows limits the length of a command line. One that is not
/// on disk fails: whether it should be deleted is the user's to say.
async fn stage(repo: &Path, paths: &[String]) -> Result<(), AppError> {
    if paths.is_empty() {
        return Ok(());
    }
    let args = ["--literal-pathspecs", "add", "--ignore-removal", "--pathspec-from-file=-", "--pathspec-file-nul"];
    let output = run_command(git_command(repo, &args), "add", Some(paths.join("\0").as_bytes())).await?;
    if output.ok() {
        Ok(())
    } else {
        Err(output.failure("Commit failed"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::checkout_git::test_support::*;
    use super::super::checkout_git::*;
    use super::*;

    fn remove(repo: &TestRepo, rel: &str) {
        std::fs::remove_file(repo.path().join(rel)).unwrap();
    }

    // --- preview_merge -----------------------------------------------------

    #[tokio::test]
    async fn preview_merge_lists_the_conflicts_and_changes_nothing() {
        let (repo, ours, theirs) = conflicting(&["src/con espacio/añadir.txt", "plain.txt"]);
        leave_work(&repo);
        let before = state(&repo);

        let preview = preview_merge(repo.path(), &ours, &theirs).await.unwrap();

        assert!(!preview.clean);
        assert_eq!(preview.conflicts, strings(&["plain.txt", "src/con espacio/añadir.txt"]));
        let plain = repo.git(&["show", &format!("{}:plain.txt", preview.tree)]);
        assert!(plain.contains("<<<<<<< "), "{plain}");
        assert_eq!(state(&repo), before);
        assert_eq!(merge_head(repo.path()).await.unwrap(), None);
    }

    #[tokio::test]
    async fn preview_merge_of_changes_that_fit_together_is_clean() {
        let (repo, ours, theirs) = diverged(
            |_| {},
            |repo| repo.write("ours.txt", "ours\n"),
            |repo| repo.write("theirs.txt", "theirs\n"),
        );

        let preview = preview_merge(repo.path(), &ours, &theirs).await.unwrap();

        assert!(preview.clean);
        assert_eq!(preview.conflicts, Vec::<String>::new());
        assert_eq!(
            repo.git(&["ls-tree", "--name-only", &preview.tree]),
            "README.md\nours.txt\ntheirs.txt"
        );
    }

    /// Git says there is a conflict and names no file: which folder a new file
    /// belongs in, once the other side split its folder in two.
    #[tokio::test]
    async fn preview_merge_is_not_clean_when_git_names_no_file() {
        let text = |n: usize| (0..20).map(|line| format!("{n} {line}\n")).collect::<String>();
        let (repo, ours, theirs) = diverged(
            |repo| (1..=4).for_each(|n| repo.write(&format!("a/{n}"), &text(n))),
            |repo| {
                for (n, folder) in [(1, "b"), (2, "b"), (3, "c"), (4, "c")] {
                    remove(repo, &format!("a/{n}"));
                    repo.write(&format!("{folder}/{n}"), &text(n));
                }
            },
            |repo| repo.write("a/5", "new\n"),
        );

        let preview = preview_merge(repo.path(), &ours, &theirs).await.unwrap();

        assert!(!preview.clean);
        assert_eq!(preview.conflicts, Vec::<String>::new());
    }

    #[tokio::test]
    async fn preview_merge_fails_when_git_cannot_merge() {
        let repo = TestRepo::new();
        let head = repo.git(&["rev-parse", "HEAD"]);
        let unrelated = unrelated_commit(&repo);
        let err = preview_merge(repo.path(), &head, &unrelated).await.unwrap_err();
        assert!(err.to_string().contains("unrelated histories"), "{err}");
        let err = preview_merge(repo.path(), "--quiet", &head).await.unwrap_err();
        assert!(matches!(err, AppError::Validation(_)), "{err:?}");
    }

    // --- ignored_in_the_way ------------------------------------------------

    async fn in_the_way(repo: &TestRepo, ours: &str, theirs: &str) -> Vec<String> {
        assert_eq!(dirty_files(repo.path()).await.unwrap(), Vec::<String>::new());
        let tree = preview_merge(repo.path(), ours, theirs).await.unwrap().tree;
        ignored_in_the_way(repo.path(), &tree).await.unwrap()
    }

    #[tokio::test]
    async fn ignored_in_the_way_finds_every_ignored_file_the_merge_would_replace() {
        let added = ["app/config.local", "build/x.txt", "cache", "free.local", "out/theirs.txt"];
        let (repo, ours, theirs) = diverged(
            |repo| {
                repo.write("once-tracked.local", "base\n");
                repo.git(&["add", "once-tracked.local"]);
                repo.write(".gitignore", "*.local\nbuild\ncache/\nout/\n");
            },
            |repo| remove(repo, "once-tracked.local"),
            |repo| {
                repo.write("once-tracked.local", "theirs\n");
                added.iter().for_each(|path| repo.write(path, "theirs\n"));
                repo.git(&["add", "-f", "."]);
            },
        );
        assert_eq!(in_the_way(&repo, &ours, &theirs).await, Vec::<String>::new());

        repo.write("app/config.local", "mine\n");
        // A file where the merge needs a folder, and the other way around.
        repo.write("build", "mine\n");
        repo.write("cache/deep/data", "mine\n");
        // Our branch stopped tracking it, main still changes it.
        repo.write("once-tracked.local", "mine\n");
        // The same ignored folder, another file: the merge leaves it alone.
        repo.write("out/mine.txt", "mine\n");

        assert_eq!(
            in_the_way(&repo, &ours, &theirs).await,
            strings(&["app/config.local", "build", "cache", "once-tracked.local"])
        );

        // Why it matters: git replaces them all without a word.
        start_merge(repo.path(), &theirs).await.unwrap();
        for path in ["app/config.local", "build/x.txt", "cache", "once-tracked.local"] {
            assert_eq!(read(&repo, path), "theirs\n", "{path}");
        }
        assert_eq!(read(&repo, "out/mine.txt"), "mine\n");
    }

    /// Git tracks what is on disk at these paths, so nothing would be lost.
    #[tokio::test]
    async fn ignored_in_the_way_is_not_a_file_git_tracks() {
        let (repo, ours, theirs) = diverged(
            |repo| {
                repo.write(".gitignore", "*.local\n");
                for path in ["build", "docs/deep/a", "Guide.md"] {
                    repo.write(path, &format!("{path}\n"));
                }
            },
            |_| {},
            |repo| {
                // Only the case changes: on Windows and macOS the new path
                // already exists.
                repo.git(&["mv", "Guide.md", "GUIDE.md"]);
                // A file becomes a folder, and a folder a file.
                repo.git(&["rm", "-q", "build", "docs/deep/a"]);
                repo.write("build/x.txt", "theirs\n");
                repo.write("docs", "theirs\n");
            },
        );
        assert_eq!(in_the_way(&repo, &ours, &theirs).await, Vec::<String>::new());

        repo.write("docs/deep/notes.local", "mine\n");
        assert_eq!(in_the_way(&repo, &ours, &theirs).await, strings(&["docs"]));
    }

    // --- start_merge / merge_head ------------------------------------------

    #[tokio::test]
    async fn start_merge_leaves_the_merge_to_the_user() {
        let (repo, ours, theirs) = conflicting(&["a.txt", "b.txt"]);

        start_merge(repo.path(), &theirs).await.unwrap();

        assert_eq!(merge_head(repo.path()).await.unwrap(), Some(theirs.clone()));
        assert_eq!(head_sha(repo.path()).await.unwrap(), ours);
        assert_eq!(status(&repo), ["UU a.txt", "UU b.txt"]);
        assert!(read(&repo, "a.txt").starts_with("<<<<<<< HEAD\n"));

        // Started again, what the user did stays.
        repo.write("a.txt", "resolved\n");
        repo.git(&["add", "a.txt"]);
        let before = state(&repo);
        start_merge(repo.path(), &theirs).await.unwrap();
        assert_eq!(state(&repo), before);
    }

    #[tokio::test]
    async fn start_merge_does_not_commit_even_without_conflicts() {
        let repo = TestRepo::new();
        let ours = repo.git(&["rev-parse", "HEAD"]);
        repo.git(&["branch", SPEC]);
        repo.write("theirs.txt", "theirs\n");
        let theirs = repo.commit("Theirs");
        repo.git(&["switch", "-q", SPEC]);
        // With these settings it would only move the branch.
        repo.append_config("[merge]\n\tff = only\n\tautoStash = true\n");

        start_merge(repo.path(), &theirs).await.unwrap();

        assert_eq!(head_sha(repo.path()).await.unwrap(), ours);
        assert_eq!(merge_head(repo.path()).await.unwrap(), Some(theirs));
        assert_eq!(status(&repo), ["A  theirs.txt"]);
    }

    /// Git asks who commits even for a merge it does not commit.
    #[tokio::test]
    async fn start_merge_needs_no_identity_in_the_users_config() {
        let (repo, _, theirs) = conflicting(&["a.txt"]);
        repo.append_config("[user]\n\tname =\n\temail =\n\tuseConfigOnly = true\n");

        start_merge(repo.path(), &theirs).await.unwrap();

        assert_eq!(merge_head(repo.path()).await.unwrap(), Some(theirs));
    }

    #[tokio::test]
    async fn start_merge_says_why_git_refused_and_changes_nothing() {
        let (repo, ours, theirs) = conflicting(&["a.txt"]);
        repo.write("a.txt", "the user's edit\n");
        let before = state(&repo);
        let err = start_merge(repo.path(), &theirs).await.unwrap_err().to_string();
        assert!(err.contains("Could not start the merge: ") && err.contains("a.txt"), "{err}");
        assert_eq!(state(&repo), before);
        assert_eq!(merge_head(repo.path()).await.unwrap(), None);

        repo.write("a.txt", "ours\n");
        let err = start_merge(repo.path(), &ours).await.unwrap_err().to_string();
        assert!(err.contains("Could not start the merge: "), "{err}");

        // The merge of another commit is in progress.
        start_merge(repo.path(), &theirs).await.unwrap();
        let before = state(&repo);
        let other = unrelated_commit(&repo);
        start_merge(repo.path(), &other).await.unwrap_err();
        assert_eq!(state(&repo), before);
        assert_eq!(merge_head(repo.path()).await.unwrap(), Some(theirs));
    }

    /// Why [`hidden_edits`] is looked at before a merge, and only has the files
    /// that are assumed unchanged: git itself respects the others.
    #[tokio::test]
    async fn a_merge_that_git_refuses_replaces_only_the_edits_git_assumes_away() {
        let edit = |text: &'static str| move |repo: &TestRepo| repo.write("config.txt", text);
        for (flag, kept) in [("--skip-worktree", true), ("--assume-unchanged", false)] {
            let (repo, _, theirs) = diverged(edit("base\n"), |_| {}, edit("theirs\n"));
            repo.git(&["update-index", flag, "config.txt"]);
            repo.write("config.txt", "mine\n");

            start_merge(repo.path(), &theirs).await.unwrap_err();

            assert_eq!(read(&repo, "config.txt") == "mine\n", kept, "{flag}");
            assert_eq!(hidden_edits(repo.path()).await.unwrap(), strings(&[]), "{flag}");
        }
    }

    // --- merge_leftovers ---------------------------------------------------

    fn leftovers(conflicts: &[&str], unstaged: &[&str], to_stage: &[&str]) -> MergeLeftovers {
        MergeLeftovers {
            conflicts: strings(conflicts),
            unstaged: strings(unstaged),
            to_stage: strings(to_stage),
        }
    }

    async fn left(repo: &TestRepo, conflicted: &[&str]) -> MergeLeftovers {
        merge_leftovers(repo.path(), &strings(conflicted)).await.unwrap()
    }

    #[test]
    fn has_markers_reads_the_start_of_every_line() {
        for text in [
            "<<<<<<< HEAD\n",
            "one\n>>>>>>> 1234abc\ntwo\n",
            "one\r\n<<<<<<< HEAD\r\ntwo\r\n",
            "one\n>>>>>>> 1234abc",
        ] {
            assert!(has_markers(text.as_bytes()), "{text:?}");
        }
        for text in [
            "",
            "one\n",
            " <<<<<<< HEAD\n",
            "a <<<<<<< b\n",
            "<<<<<<<\n",
            "Title\n=======\n",
            "<<<<<< HEAD\n",
        ] {
            assert!(!has_markers(text.as_bytes()), "{text:?}");
        }
    }

    #[tokio::test]
    async fn merge_leftovers_has_a_file_to_stage_once_its_markers_are_gone() {
        let paths = ["both added.txt", "con espacio/añadir.txt", "plain.txt"];
        let (repo, _, theirs) = diverged(
            |repo| paths[1..].iter().for_each(|path| repo.write(path, "base\n")),
            |repo| paths.iter().for_each(|path| repo.write(path, "ours\n")),
            |repo| paths.iter().for_each(|path| repo.write(path, "theirs\n")),
        );
        start_merge(repo.path(), &theirs).await.unwrap();
        assert_eq!(status(&repo)[0], "AA both added.txt");
        assert_eq!(left(&repo, &paths).await, leftovers(&paths, &[], &[]));

        repo.write("both added.txt", "ours and theirs\n");
        repo.write("con espacio/añadir.txt", "ours\r\n>>>>>>> 1234abc\r\n");
        repo.write("plain.txt", "ours\n");
        assert_eq!(
            left(&repo, &paths).await,
            leftovers(&paths[1..2], &[], &[paths[0], paths[2]])
        );

        repo.write("con espacio/añadir.txt", "");
        let before = state(&repo);
        assert_eq!(left(&repo, &paths).await, leftovers(&[], &[], &paths));
        assert_eq!(state(&repo), before, "it only looks");

        remove(&repo, "plain.txt");
        assert_eq!(
            left(&repo, &paths).await,
            leftovers(&paths[2..], &[], &paths[..2]),
            "deleted by hand"
        );
    }

    /// Nothing on disk tells that the user looked at these.
    #[tokio::test]
    async fn merge_leftovers_never_takes_a_conflict_without_markers_as_resolved() {
        const MOVED: &str = "moved\nin both\n";
        let (repo, _, theirs) = diverged(
            |repo| {
                repo.write(".gitattributes", "*.lock -merge\n*.wide conflict-marker-size=12\n");
                for path in ["a.wide", "app.lock", "gone in ours", "gone in theirs", "icon", "logo.png"] {
                    repo.write(path, &format!("{path}\n"));
                }
                repo.write("moved", MOVED);
            },
            |repo| {
                for path in ["a.wide", "app.lock", "gone in theirs"] {
                    repo.write(path, "ours\n");
                }
                // Binary only in theirs: what git leaves on disk is text.
                repo.write("icon", "ours\n");
                repo.write("logo.png", "\0ours");
                repo.write("moved by us", MOVED);
                remove(repo, "gone in ours");
                remove(repo, "moved");
            },
            |repo| {
                for path in ["a.wide", "app.lock", "gone in ours"] {
                    repo.write(path, "theirs\n");
                }
                repo.write("icon", "\0theirs");
                repo.write("logo.png", "\0theirs");
                repo.write("moved by them", MOVED);
                remove(repo, "gone in theirs");
                remove(repo, "moved");
            },
        );
        start_merge(repo.path(), &theirs).await.unwrap();
        let entries = status(&repo);
        assert_eq!(
            entries,
            [
                "UU a.wide",
                "UU app.lock",
                "DU gone in ours",
                "UD gone in theirs",
                "UU icon",
                "UU logo.png",
                "DD moved",
                "UA moved by them",
                "AU moved by us",
            ]
        );
        let all: Vec<&str> = entries.iter().map(|entry| &entry[3..]).collect();

        assert_eq!(left(&repo, &all).await, leftovers(&all, &[], &[]));

        // Staged by the user, they are resolved.
        repo.write("a.wide", "ours\n");
        repo.git(&["add", "-A"]);
        assert_eq!(left(&repo, &all).await, leftovers(&[], &[], &[]));
    }

    #[tokio::test]
    async fn merge_leftovers_checks_what_the_user_staged() {
        let paths = ["as ours.txt", "edited.txt", "marked.txt", "moved.txt", "removed.txt", "staged.txt"];
        // Long enough for git to see that a file was moved.
        let text = |path: &str, side: &str| format!("{}{side}\n", format!("{path}\n").repeat(20));
        let write = |side: &'static str| {
            move |repo: &TestRepo| paths.iter().for_each(|path| repo.write(path, &text(path, side)))
        };
        let (repo, _, theirs) = diverged(write("base"), write("ours"), |repo| {
            write("theirs")(repo);
            // Not a conflict: it is about them.
            repo.write("docs/conflicts.md", "<<<<<<< HEAD\n");
        });
        start_merge(repo.path(), &theirs).await.unwrap();
        repo.write("as ours.txt", &text("as ours.txt", "ours"));
        repo.write("staged.txt", &text("staged.txt", "both"));
        repo.write("edited.txt", &text("edited.txt", "both"));
        remove(&repo, "removed.txt");
        std::fs::rename(repo.path().join("moved.txt"), repo.path().join("new name.txt")).unwrap();
        repo.git(&["add", "-A"]);
        let renamed = repo.git(&["status", "--porcelain=v1"]);
        assert!(renamed.contains("R  moved.txt -> \"new name.txt\""), "{renamed}");
        assert_eq!(left(&repo, &paths).await, leftovers(&["marked.txt", "new name.txt"], &[], &[]));

        repo.write("marked.txt", &text("marked.txt", "both"));
        repo.write("new name.txt", &text("moved.txt", "both"));
        repo.git(&["add", "-A"]);
        assert_eq!(left(&repo, &paths).await, leftovers(&[], &[], &[]));

        repo.write("edited.txt", &text("edited.txt", "after staging it"));
        repo.write("README.md", "# Not of the merge\n");
        repo.write("sub/new.txt", "untracked\n");
        assert_eq!(
            left(&repo, &paths).await,
            leftovers(&[], &["README.md", "edited.txt", "sub/new.txt"], &[])
        );
    }

    /// `commit -a` would put it in the merge without anybody having staged it.
    #[tokio::test]
    async fn merge_leftovers_has_a_moved_submodule_that_the_config_ignores() {
        let (repo, _sub) = with_submodule();
        repo.append_config("[submodule \"sub\"]\n\tignore = all\n");
        repo.git(&["switch", "-q", "-c", SPEC]);
        repo.git(&["switch", "-q", "main"]);
        repo.write("theirs.txt", "theirs\n");
        let theirs = repo.commit("Theirs");
        repo.git(&["switch", "-q", SPEC]);
        start_merge(repo.path(), &theirs).await.unwrap();

        commit_in_submodule(&repo);
        assert_eq!(left(&repo, &[]).await, leftovers(&[], &["sub"], &[]));
        repo.git(&["add", "--force", "sub"]);
        assert_eq!(left(&repo, &[]).await, leftovers(&[], &[], &[]));
        // Staged, and moved again.
        commit_in_submodule(&repo);
        assert_eq!(left(&repo, &[]).await, leftovers(&[], &["sub"], &[]));
    }

    // --- commit_merge ------------------------------------------------------

    const MERGE: &str = "Merge main into the spec";

    /// [`conflicting`] with the merge started and `paths` resolved on disk.
    async fn resolved(paths: &[&str]) -> (TestRepo, String, String) {
        let (repo, ours, theirs) = conflicting(paths);
        start_merge(repo.path(), &theirs).await.unwrap();
        paths.iter().for_each(|path| repo.write(path, "ours and theirs\n"));
        (repo, ours, theirs)
    }

    async fn commit_paths(repo: &TestRepo, ours: &str, theirs: &str, paths: &[&str]) -> Result<String, AppError> {
        commit_merge(repo.path(), SPEC, ours, theirs, &strings(paths), MERGE).await
    }

    /// Nothing was committed, and the merge can go on.
    async fn assert_still_merging(repo: &TestRepo, ours: &str, theirs: &str) {
        assert_eq!(tip(repo, SPEC), ours);
        assert_eq!(tip(repo, "main"), theirs);
        assert_eq!(merge_head(repo.path()).await.unwrap().as_deref(), Some(theirs));
        assert!(!repo.path().join(".git/index.lock").exists(), "index.lock left");
    }

    fn assert_merged(repo: &TestRepo, sha: &str, ours: &str, theirs: &str) {
        assert_eq!(tip(repo, SPEC), sha);
        assert_eq!(repo.git(&["log", "-1", "--format=%P", sha]), format!("{ours} {theirs}"));
    }

    #[tokio::test]
    async fn commit_merge_commits_the_resolution_with_both_parents() {
        let paths = ["[a].txt", "con espacio/añadir.txt"];
        let (repo, ours, theirs) = resolved(&paths).await;
        let message = "Merge main into the spec\n\n# Conflicts, not a comment\n- [a].txt";
        let to_stage = left(&repo, &paths).await.to_stage;

        let sha = commit_merge(repo.path(), SPEC, &ours, &theirs, &to_stage, message)
            .await
            .unwrap();

        assert_merged(&repo, &sha, &ours, &theirs);
        assert_eq!(message_of(&repo, &sha), message);
        assert_eq!(
            repo.git(&["log", "-1", "--format=%an <%ae>|%cn <%ce>", &sha]),
            "Agent Board <agent@agent-board.local>|Agent Board <chain@agent-board.local>"
        );
        for path in paths {
            assert_eq!(repo.git(&["show", &format!("{sha}:{path}")]), "ours and theirs");
        }
        assert_eq!(current_branch(repo.path()).await.unwrap().as_deref(), Some(SPEC));
        assert_eq!(merge_head(repo.path()).await.unwrap(), None);
        assert_eq!(dirty_files(repo.path()).await.unwrap(), Vec::<String>::new());
        // It is never taken for a task's commit that no row names.
        for parent in [&ours, &theirs] {
            assert_eq!(unrecorded_commit(repo.path(), SPEC, parent, message).await.unwrap(), None);
        }
    }

    #[tokio::test]
    async fn commit_merge_commits_what_the_user_staged() {
        let (repo, ours, theirs) = resolved(&["a.txt"]).await;
        repo.git(&["add", "a.txt"]);
        let sha = commit_paths(&repo, &ours, &theirs, &[]).await.unwrap();
        assert_merged(&repo, &sha, &ours, &theirs);
        assert_eq!(repo.git(&["show", &format!("{sha}:a.txt")]), "ours and theirs");

        // Resolved as it was in ours: there is nothing to commit but the merge.
        let (repo, ours, theirs) = resolved(&["a.txt"]).await;
        repo.write("a.txt", "ours\n");
        repo.git(&["add", "a.txt"]);
        assert_eq!(status(&repo), Vec::<String>::new());
        let sha = commit_paths(&repo, &ours, &theirs, &[]).await.unwrap();
        assert_merged(&repo, &sha, &ours, &theirs);
    }

    #[tokio::test]
    async fn commit_merge_works_on_files_with_crlf() {
        let (repo, ours, theirs) = conflicting(&["a.txt"]);
        repo.append_config("[core]\n\tautocrlf = true\n");
        // Checked out again, now with CRLF.
        repo.git(&["switch", "-q", "main"]);
        repo.git(&["switch", "-q", SPEC]);
        assert_eq!(read(&repo, "a.txt"), "ours\r\n");
        start_merge(repo.path(), &theirs).await.unwrap();
        let marked = read(&repo, "a.txt");
        assert!(marked.contains("<<<<<<< HEAD\r\nours\r\n"), "{marked:?}");
        assert_eq!(left(&repo, &["a.txt"]).await, leftovers(&["a.txt"], &[], &[]));

        repo.write("a.txt", "ours\r\ntheirs\r\n");
        assert_eq!(left(&repo, &["a.txt"]).await, leftovers(&[], &[], &["a.txt"]));
        let sha = commit_paths(&repo, &ours, &theirs, &["a.txt"]).await.unwrap();

        assert_merged(&repo, &sha, &ours, &theirs);
        assert_eq!(repo.git(&["show", &format!("{sha}:a.txt")]), "ours\ntheirs");
        assert_eq!(dirty_files(repo.path()).await.unwrap(), Vec::<String>::new());
    }

    /// `commit -a` alone would commit all of these, markers included.
    #[tokio::test]
    async fn commit_merge_refuses_what_is_neither_staged_nor_named() {
        // Read as a pattern, the first path would stage the second file.
        let (repo, ours, theirs) = resolved(&["[a].txt", "a.txt"]).await;
        let marked = "<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> main\n";
        repo.write("a.txt", marked);
        let err = commit_paths(&repo, &ours, &theirs, &["[a].txt"]).await.unwrap_err();
        let (code, _, files) = precondition(err);
        assert_eq!((code, files), (CONFLICTS_LEFT, strings(&["a.txt"])));
        assert_still_merging(&repo, &ours, &theirs).await;
        assert_eq!(status(&repo), ["M  [a].txt", "UU a.txt"]);

        // Named by mistake: the markers are still there.
        let err = commit_paths(&repo, &ours, &theirs, &["a.txt"]).await.unwrap_err();
        assert_eq!(precondition(err).0, CONFLICTS_LEFT);
        assert_still_merging(&repo, &ours, &theirs).await;
        assert_eq!(read(&repo, "a.txt"), marked);

        repo.write("a.txt", "ours and theirs\n");
        repo.write("README.md", "# Edited meanwhile\n");
        let err = commit_paths(&repo, &ours, &theirs, &["a.txt"]).await.unwrap_err();
        let (code, _, files) = precondition(err);
        assert_eq!((code, files), (UNSTAGED_FILES, strings(&["README.md"])));
        assert_still_merging(&repo, &ours, &theirs).await;
    }

    #[tokio::test]
    async fn commit_merge_does_not_take_a_missing_file_as_a_deletion() {
        let (repo, ours, theirs) = resolved(&["a.txt", "b.txt"]).await;
        remove(&repo, "a.txt");

        let err = commit_paths(&repo, &ours, &theirs, &["a.txt", "b.txt"]).await.unwrap_err();

        assert!(err.to_string().contains("a.txt"), "{err}");
        assert_still_merging(&repo, &ours, &theirs).await;
        assert_eq!(status(&repo), ["UU a.txt", "UU b.txt"]);
    }

    #[tokio::test]
    async fn commit_merge_loses_nothing_when_a_hook_fails() {
        let (repo, ours, theirs) = resolved(&["a.txt"]).await;
        repo.hook("pre-commit", "echo 'hook says no' >&2\nexit 1\n");

        let err = commit_paths(&repo, &ours, &theirs, &["a.txt"]).await.unwrap_err().to_string();

        assert!(err.contains("Commit failed: ") && err.contains("hook says no"), "{err}");
        assert_still_merging(&repo, &ours, &theirs).await;
        assert_eq!(read(&repo, "a.txt"), "ours and theirs\n");

        // Once the hook passes, what is left is already staged.
        repo.hook("pre-commit", "exit 0\n");
        assert_eq!(left(&repo, &["a.txt"]).await, leftovers(&[], &[], &[]));
        let sha = commit_paths(&repo, &ours, &theirs, &[]).await.unwrap();
        assert_merged(&repo, &sha, &ours, &theirs);
    }

    #[tokio::test]
    async fn commit_merge_loses_nothing_when_the_index_is_locked() {
        let (repo, ours, theirs) = resolved(&["a.txt"]).await;
        // Another git command of the user's is running.
        repo.write(".git/index.lock", "");
        let before = state(&repo);
        let err = commit_paths(&repo, &ours, &theirs, &["a.txt"]).await.unwrap_err();
        assert!(err.to_string().contains("index.lock"), "{err}");
        assert_eq!(state(&repo), before);

        remove(&repo, ".git/index.lock");
        assert_still_merging(&repo, &ours, &theirs).await;
        let sha = commit_paths(&repo, &ours, &theirs, &["a.txt"]).await.unwrap();
        assert_merged(&repo, &sha, &ours, &theirs);
    }

    #[tokio::test]
    async fn commit_merge_is_refused_when_head_leaves_the_branch_during_the_hooks() {
        let (repo, ours, theirs) = resolved(&["a.txt"]).await;
        repo.git(&["branch", "other"]);
        repo.hook("pre-commit", "git symbolic-ref HEAD refs/heads/other\n");

        let err = commit_paths(&repo, &ours, &theirs, &["a.txt"]).await.unwrap_err();

        assert_eq!(
            precondition(err),
            (WRONG_BRANCH, format!("The checkout is on other. Switch to {SPEC} first."), vec![])
        );
        assert_eq!(tip(&repo, "other"), ours);
        assert_still_merging(&repo, &ours, &theirs).await;

        repo.git(&["symbolic-ref", "HEAD", &format!("refs/heads/{SPEC}")]);
        repo.hook("pre-commit", "exit 0\n");
        let sha = commit_paths(&repo, &ours, &theirs, &[]).await.unwrap();
        assert_merged(&repo, &sha, &ours, &theirs);
    }

    #[tokio::test]
    async fn commit_merge_is_refused_when_the_branch_moves_during_the_hooks() {
        let (repo, ours, theirs) = resolved(&["a.txt"]).await;
        let spec_ref = format!("refs/heads/{SPEC}");
        repo.hook("pre-commit", &format!("git update-ref {spec_ref} {theirs}\n"));

        let err = commit_paths(&repo, &ours, &theirs, &["a.txt"]).await.unwrap_err();

        assert_eq!(precondition(err).0, HEAD_MOVED);
        assert_eq!(tip(&repo, SPEC), theirs, "nothing was committed on top");

        repo.git(&["update-ref", &spec_ref, &ours]);
        assert_still_merging(&repo, &ours, &theirs).await;
        assert_eq!(read(&repo, "a.txt"), "ours and theirs\n");
    }

    #[tokio::test]
    async fn commit_merge_stages_nothing_when_the_checkout_is_not_the_expected_one() {
        let (repo, ours, theirs) = resolved(&["a.txt"]).await;
        let before = state(&repo);

        let moved = commit_paths(&repo, &"0".repeat(40), &theirs, &["a.txt"]).await.unwrap_err();
        assert_eq!(precondition(moved).0, HEAD_MOVED);
        let other_merge = commit_paths(&repo, &ours, &ours, &["a.txt"]).await.unwrap_err();
        assert!(matches!(other_merge, AppError::Conflict(_)), "{other_merge:?}");

        assert_eq!(state(&repo), before);
        assert_still_merging(&repo, &ours, &theirs).await;
    }

    /// `git merge --quit` and `git checkout -b` end the merge and keep its
    /// files: a commit of them would have one parent.
    #[tokio::test]
    async fn commit_merge_never_makes_a_commit_with_one_parent() {
        let (repo, ours, theirs) = resolved(&["a.txt"]).await;
        repo.git(&["add", "a.txt"]);
        repo.git(&["merge", "--quit"]);

        // The second one as if it ended right before git started to commit.
        for err in [
            commit_paths(&repo, &ours, &theirs, &[]).await.unwrap_err(),
            guarded_commit(repo.path(), SPEC, &ours, Some(&theirs), MERGE).await.unwrap_err(),
        ] {
            assert!(matches!(err, AppError::Conflict(_)), "{err:?}");
            assert!(err.to_string().contains("no longer in progress"), "{err}");
        }

        assert_eq!(tip(&repo, SPEC), ours);
        assert_eq!(status(&repo), ["M  a.txt"]);
        assert_eq!(read(&repo, "a.txt"), "ours and theirs\n");
    }

    #[tokio::test]
    async fn commit_merge_says_where_a_commit_landed_and_how_to_keep_it() {
        let (repo, ours, theirs) = resolved(&["a.txt"]).await;
        repo.git(&["branch", "other"]);
        repo.hook("commit-msg", "git symbolic-ref HEAD refs/heads/other\n");

        let err = commit_paths(&repo, &ours, &theirs, &["a.txt"]).await.unwrap_err();

        let landed = tip(&repo, "other");
        let short = &landed[..7];
        assert_eq!(
            precondition(err),
            (
                WRONG_BRANCH,
                format!("Commit {short} is on other, not on {SPEC}: the checkout changed while it was being made. To keep the commit, run `git merge --ff-only {short}` on {SPEC}, then try again."),
                vec![]
            )
        );
        assert_eq!(tip(&repo, SPEC), ours);

        // Done as it says, the merge is on the branch.
        repo.git(&["switch", "-q", SPEC]);
        repo.git(&["merge", "-q", "--ff-only", short]);
        assert_merged(&repo, &landed, &ours, &theirs);
    }

    #[tokio::test]
    async fn commit_merge_never_returns_the_merge_under_a_commit_of_the_users() {
        let (repo, ours, theirs) = resolved(&["a.txt"]).await;
        repo.hook("post-commit", USER_COMMITS_RIGHT_AFTER);

        let err = commit_paths(&repo, &ours, &theirs, &["a.txt"]).await.unwrap_err();

        let users = tip(&repo, SPEC);
        let made = repo.git(&["rev-parse", &format!("{users}^")]);
        assert_eq!(repo.git(&["log", "-1", "--format=%P", &made]), format!("{ours} {theirs}"));
        assert_eq!(
            precondition(err),
            (
                HEAD_MOVED,
                format!(
                    "Commit {} was made, but another commit was made on {SPEC} right after it ({}). Both are on {SPEC}: check them, then try again to go on with both.",
                    &made[..7], &users[..7]
                ),
                vec![]
            )
        );
    }

    /// On Windows a command line has at most 32767 characters.
    #[tokio::test]
    async fn stage_takes_more_paths_than_fit_in_a_command_line() {
        let repo = TestRepo::new();
        let paths: Vec<String> = (0..400).map(|n| format!("{}/{n}.txt", "long".repeat(25))).collect();
        assert!(paths.concat().len() > 40_000);
        paths.iter().for_each(|path| repo.write(path, "text\n"));

        stage(repo.path(), &paths).await.unwrap();

        let staged = status(&repo);
        assert_eq!(staged.len(), paths.len());
        assert!(staged.iter().all(|entry| entry.starts_with("A  ")), "{staged:?}");
    }

    #[tokio::test]
    async fn files_with_markers_reads_the_commit_not_the_disk() {
        let (repo, _, theirs) = conflicting(&["fixed.txt", "left.txt", "other.txt"]);
        start_merge(repo.path(), &theirs).await.unwrap();
        repo.write("fixed.txt", "ours and theirs\n");
        let sha = repo.commit("Merge");
        repo.write("fixed.txt", "<<<<<<< HEAD\n");
        repo.write("left.txt", "fixed since\n");

        let asked = strings(&["fixed.txt", "left.txt", "not there.txt"]);
        assert_eq!(files_with_markers(repo.path(), &sha, &asked).await, strings(&["left.txt"]));
    }

    /// What tells a merge the user committed in their editor.
    #[tokio::test]
    async fn a_merge_the_user_committed_has_both_tips_in_its_history() {
        let (repo, ours, theirs) = resolved(&["a.txt"]).await;
        let sha = repo.commit("Merge main, by hand");

        let path = repo.path();
        assert_eq!(merge_head(path).await.unwrap(), None);
        assert!(is_ancestor(path, &ours, &sha).await.unwrap());
        assert_eq!(merge_base(path, &sha, &theirs).await.unwrap(), Some(theirs));
        assert_eq!(dirty_files(path).await.unwrap(), Vec::<String>::new());
    }
}
