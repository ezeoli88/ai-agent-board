//! The conflicts of a spec's PR with its base branch, and the merge that
//! resolves them.
//!
//! Create PR looks for them before it pushes anything ([`find_conflicts`]) and
//! leaves the PR card in `merge_conflicts` ([`record_conflicts`]). From there:
//! - Resolve in VS Code ([`start_merge`]) merges the base branch into the spec
//!   branch, in the repository's own checkout, and stops before the commit;
//! - Conflicts resolved ([`resolve`], from the resolve-conflicts route) commits
//!   the merge, or takes the one the user committed, and creates the PR;
//! - Back to review ([`back_to_review`]) leaves the conflicts for later.
//!
//! The merge is the user's: nothing here gives it up or discards a file. Every
//! check comes before the checkout changes, and a refusal says what to do next.
//! While the server starts or finishes the merge it holds the card (`approved`,
//! with its conflicts), and by it the checkout: nothing else starts there. Then
//! the card settles even if the request is dropped or its work panics.
//!
//! Every git command goes through `services::checkout_git` and
//! `services::checkout_merge`, from the top folder of the checkout: git's paths
//! are relative to it, and the repository may be registered by a folder inside. The card's states are in
//! `services::spec_chain_service`. The spec stays `ready` all along: no agent
//! runs in the checkout.

use std::path::{Path as FsPath, PathBuf};

use axum::{
    extract::{Path, State},
    Json,
};
use serde_json::{json, Value};
use tracing::{error, info, warn};

use crate::error::AppError;
use crate::models::task::{Task, TaskKind};
use crate::routes::spec_chain::{self, head_moved, reason_text, readable, Chain};
use crate::routes::tasks::{self, TaskAction};
use crate::services::checkout_git::{self, short_sha};
use crate::services::checkout_merge::{self, MergePreview};
use crate::services::editor_service;
use crate::services::spec_chain_service::{self, PrTip};
use crate::AppState;

/// A merge would replace files git ignores: it never asks about those.
const IGNORED_FILES: &str = "IGNORED_FILES";
/// A merge could replace changes that git was told not to look at.
const HIDDEN_CHANGES: &str = "HIDDEN_CHANGES";
/// A merge died half way and left files behind.
const HALF_MERGED: &str = "HALF_MERGED";

// ============================================================================
// Warnings
// ============================================================================

/// Tells the user about something that did not stop the action: on the card's
/// log, and in the answer's `warnings`, which is what the page shows.
async fn warn_user(state: &AppState, card_id: &str, warnings: &mut Vec<String>, text: String) {
    warn!(task_id = card_id, text, "Warning on a spec PR card");
    state.sse_emitter.emit_log(card_id, "warn", &text, None).await;
    warnings.push(text);
}

/// The answer `body` with its `warnings`, left out when there are none.
pub(crate) fn with_warnings(mut body: Value, warnings: Vec<String>) -> Value {
    if !warnings.is_empty() {
        body["warnings"] = json!(warnings);
    }
    body
}

// ============================================================================
// Create PR
// ============================================================================

/// Whether the spec branch merges with its base branch.
pub(crate) enum Mergeable {
    Yes,
    /// It conflicts in these files (git may name none).
    No(Vec<String>),
    /// It can't be told, with the warning that says why. The PR can be created
    /// all the same, and its provider shows the conflicts.
    Unknown(String),
}

/// Looks for conflicts of the spec `branch` with `origin`'s `base`. Only looks:
/// the checkout, the index and every branch stay as they are.
pub(crate) async fn find_conflicts(
    state: &AppState,
    card_id: &str,
    repo: &FsPath,
    branch: &str,
    base: &str,
) -> Mergeable {
    match preview_with_latest(repo, branch, base).await {
        Ok(preview) if preview.clean => Mergeable::Yes,
        Ok(preview) => Mergeable::No(preview.conflicts),
        Err(e) => {
            let skipped = format!(
                "The check for conflicts with {base} was skipped, and the PR goes on without it. Reason: {}",
                reason_text(&e)
            );
            warn_user(state, card_id, &mut vec![], skipped.clone()).await;
            Mergeable::Unknown(skipped)
        }
    }
}

async fn preview_with_latest(repo: &FsPath, branch: &str, base: &str) -> Result<MergePreview, AppError> {
    checkout_git::fetch_branch(repo, base).await?;
    let ours = checkout_git::resolve_base(repo, branch).await?;
    let theirs = checkout_git::remote_tip(repo, base)
        .await?
        .ok_or_else(|| AppError::Conflict(format!("There is no origin/{base}.")))?;
    checkout_merge::preview_merge(repo, &ours, &theirs).await
}

/// Leaves the claimed card in `merge_conflicts` because `base` conflicts in
/// `files`, and returns the answer of the request that found it. `resolved` is
/// what Conflicts resolved did just before, if it was that.
///
/// No `error` event: an open chat shows it as a failed task.
pub(crate) async fn record_conflicts(
    state: &AppState,
    card_id: &str,
    spec_id: &str,
    base: &str,
    files: Vec<String>,
    resolved: Option<Resolved>,
) -> Result<Value, AppError> {
    let (message, error) = conflict_texts(base, files.len(), resolved.as_ref().map(|resolved| resolved.done.as_str()));
    let (id, stored) = (card_id.to_string(), files.clone());
    state
        .db
        .call(move |conn| spec_chain_service::record_pr_conflicts(conn, &id, &stored, &error))
        .await?;
    info!(task_id = card_id, files = files.len(), "The spec PR conflicts with its base branch");
    state.sse_emitter.emit_log(card_id, "warn", &message, None).await;
    spec_chain::task_changed(state, spec_id, card_id, "merge_conflicts").await;
    let body = json!({ "status": "merge_conflicts", "conflict_files": files, "message": message });
    Ok(with_warnings(body, resolved.map(|resolved| resolved.warnings).unwrap_or_default()))
}

/// What the user reads when the PR was not created because of conflicts in
/// `files` files: right away, and on the card from then on. `done` is
/// [`Resolved::done`].
fn conflict_texts(base: &str, files: usize, done: Option<&str>) -> (String, String) {
    let conflicts = format!("conflicts with {base}{}.", in_files(files));
    let next = format!("Click Resolve in VS Code to merge {base} and fix the conflicts.");
    match done {
        None => (
            format!("The PR was not created: the spec branch {conflicts} {next}"),
            format!("The spec branch {conflicts} Nothing was pushed, and your checkout was not changed."),
        ),
        Some(done) => {
            let what = format!("{done}, but the spec branch still {conflicts}");
            (format!("{what} {next}"), format!("{what} Nothing was pushed."))
        }
    }
}

/// ` in 2 files`, or nothing when git named none.
fn in_files(count: usize) -> String {
    match count {
        0 => String::new(),
        1 => " in 1 file".to_string(),
        n => format!(" in {n} files"),
    }
}

// ============================================================================
// The card and its checkout
// ============================================================================

/// A PR card in `merge_conflicts`, and where they are resolved.
#[derive(Clone)]
struct Conflicted {
    card: Task,
    chain: Chain,
    /// The top folder of the checkout.
    repo: PathBuf,
    /// The spec branch.
    branch: String,
    /// The branch the PR goes into.
    base: String,
    /// The card's last commit: the merge is made on top of it.
    tip: String,
}

/// The PR card `id`, in `merge_conflicts`. Any other task is refused.
async fn conflicted_card(state: &AppState, id: &str) -> Result<Task, AppError> {
    let task = tasks::load_task(state, id).await?;
    if task.kind == TaskKind::Standard {
        return Err(AppError::Validation("Only the PR card of a spec can do this.".to_string()));
    }
    tasks::guard_spec_task(&task, TaskAction::ResolveConflicts)?;
    Ok(task)
}

async fn load_chain(state: &AppState, card: &Task) -> Result<Chain, AppError> {
    let spec_id = card
        .spec_id
        .as_deref()
        .ok_or_else(|| AppError::Conflict("The PR card has no spec.".to_string()))?;
    spec_chain::load_chain(state, spec_id).await
}

impl Conflicted {
    /// Refused while another spec holds the checkout, and without a checkout.
    async fn load(state: &AppState, card: Task) -> Result<Self, AppError> {
        let chain = load_chain(state, &card).await?;
        let tip = spec_chain::free_pr_tip(state, &chain)
            .await?
            .ok_or_else(|| AppError::Conflict("The spec branch has no commits to merge into.".to_string()))?;
        let (folder, branch) = chain.workspace().map_err(AppError::Validation)?;
        let (repo, branch) = (checkout_git::top_level(folder).await.map_err(readable)?, branch.to_string());
        let base = chain
            .spec
            .base_branch
            .clone()
            .ok_or_else(|| AppError::Conflict("The spec has no base branch.".to_string()))?;
        Ok(Self { card, chain, repo, branch, base, tip })
    }

    /// Takes the card, and by it the checkout, for this request. It must end in
    /// [`Self::give_back`], or with the merge or the PR recorded.
    async fn claim(&self, state: &AppState) -> Result<(), AppError> {
        let id = self.card.id.clone();
        state
            .db
            .call(move |conn| spec_chain_service::begin_conflict_resolution(conn, &id))
            .await?;
        spec_chain::task_changed(state, &self.chain.spec.id, &self.card.id, "approved").await;
        Ok(())
    }

    /// Returns the claimed card to `merge_conflicts`, with `refusal` on it: the
    /// page that asked may be gone. Returns what to answer.
    async fn give_back(&self, state: &AppState, refusal: AppError) -> AppError {
        let reason = reason_text(&refusal);
        warn!(task_id = %self.card.id, reason, "The merge of a spec PR stopped");
        let (id, error) = (self.card.id.clone(), reason.clone());
        match state
            .db
            .call(move |conn| spec_chain_service::return_to_conflicts(conn, &id, &error))
            .await
        {
            Ok(()) => {
                state.sse_emitter.emit_log(&self.card.id, "warn", &reason, None).await;
                spec_chain::task_changed(state, &self.chain.spec.id, &self.card.id, "merge_conflicts").await;
            }
            // A restart returns it.
            Err(e) => error!(task_id = %self.card.id, error = %e, "Could not return the PR card to its conflicts"),
        }
        refusal
    }
}

/// The result of `work` on a claimed card, run in a task of its own so that a
/// panic is one more error.
async fn caught<T: Send + 'static>(
    work: impl std::future::Future<Output = Result<T, AppError>> + Send + 'static,
) -> Result<T, AppError> {
    tokio::spawn(work).await.unwrap_or_else(|e| {
        error!(error = %e, "The merge of a spec PR panicked");
        Err(AppError::Internal(anyhow::anyhow!("It stopped unexpectedly.")))
    })
}

/// The commit being merged into `branch` in the checkout, if any.
async fn merge_in_progress(repo: &FsPath, branch: &str) -> Result<Option<String>, AppError> {
    if checkout_git::current_branch(repo).await?.as_deref() != Some(branch) {
        return Ok(None);
    }
    checkout_git::merge_head(repo).await
}

/// The conflicted files as the card has them.
fn card_files(card: &Task) -> Vec<String> {
    card.conflict_files
        .as_deref()
        .and_then(|files| serde_json::from_str(files).ok())
        .unwrap_or_default()
}

// ============================================================================
// Resolve in VS Code
// ============================================================================

/// POST /api/tasks/:id/start-merge - Resolve in VS Code.
///
/// Merges `origin`'s base branch, fetched now, into the spec branch in the
/// checkout, stops before the commit and opens the checkout in VS Code. The
/// card ends in `merge_conflicts` again, with the files of this merge, and is
/// claimed meanwhile ([`Conflicted::claim`]). While a merge is in progress on
/// the spec branch, it only opens VS Code.
///
/// Refused (409) unless no other spec holds the checkout, the checkout is clean
/// on the spec branch at the card's last commit, with no changes that git hides,
/// the merge still has conflicts, and no file git ignores would be replaced.
/// What can be told without a fetch is refused before anything changes; after
/// it, the card also has the reason.
///
/// Answers `{opened, path, conflict_files}`, with `warnings` when the base could
/// not be fetched or VS Code did not open.
pub(crate) async fn start_merge(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    info!(id = %id, "POST /tasks/:id/start-merge");
    let at = Conflicted::load(&state, conflicted_card(&state, &id).await?).await?;

    if merge_in_progress(&at.repo, &at.branch).await.map_err(readable)?.is_some() {
        return Ok(Json(at.open_checkout(&state, &card_files(&at.card), vec![]).await));
    }
    at.ensure_ready().await.map_err(readable)?;
    // The fetch and the repository's hooks and filters can take long, and a
    // merge cut half way would leave a checkout nobody understands.
    tasks::detached("Starting the merge", async move { at.start(&state).await }).await.map(Json)
}

impl Conflicted {
    /// Opens the checkout in VS Code, and the answer that says so. The merge is
    /// already started: a VS Code that does not is only a warning.
    async fn open_checkout(&self, state: &AppState, files: &[String], mut warnings: Vec<String>) -> Value {
        let opened = editor_service::open_in_vscode(&self.repo);
        if let Err(e) = &opened {
            warn_user(state, &self.card.id, &mut warnings, reason_text(e)).await;
        }
        let path = self.repo.display().to_string();
        with_warnings(json!({ "opened": opened.is_ok(), "path": path, "conflict_files": files }), warnings)
    }

    /// Claims the card, starts the merge and opens it.
    async fn start(self, state: &AppState) -> Result<Value, AppError> {
        self.claim(state).await?;
        let (at, own) = (self.clone(), state.clone());
        match caught(async move { at.merge(&own).await }).await {
            Ok((files, warnings)) => {
                spec_chain::task_changed(state, &self.chain.spec.id, &self.card.id, "merge_conflicts").await;
                Ok(self.open_checkout(state, &files, warnings).await)
            }
            Err(e) => Err(self.give_back(state, readable(e)).await),
        }
    }

    /// Starts the merge in the checkout and leaves the claimed card waiting for
    /// the user. Returns the files with conflicts, and the warnings.
    async fn merge(&self, state: &AppState) -> Result<(Vec<String>, Vec<String>), AppError> {
        let mut warnings = vec![];
        let (theirs, files) = self.merge_to_start(state, &mut warnings).await?;
        if let Err(e) = checkout_merge::start_merge(&self.repo, &theirs).await {
            return Err(self.not_started(e).await);
        }

        let note = format!(
            "The merge of {} into the spec branch is in progress in your checkout. Fix the conflicts in VS Code, then click Conflicts resolved.",
            self.base
        );
        let (id, stored) = (self.card.id.clone(), files.clone());
        state
            .db
            .call(move |conn| spec_chain_service::record_merge_started(conn, &id, &stored, &note))
            .await?;
        info!(task_id = %self.card.id, theirs, "Started merging the base branch into the spec branch");
        let started = format!("Started merging {} into {}, with conflicts{}", self.base, self.branch, in_files(files.len()));
        state.sse_emitter.emit_log(&self.card.id, "info", &started, None).await;
        Ok((files, warnings))
    }

    /// Why git did not start the merge. One that died half way leaves files that
    /// look like the user's changes, and are not.
    async fn not_started(&self, e: AppError) -> AppError {
        let left = checkout_git::dirty_files(&self.repo).await.unwrap_or_default();
        if left.is_empty() {
            return e;
        }
        AppError::Precondition {
            code: HALF_MERGED,
            message: format!(
                "The merge stopped half way and left changes in your checkout. They come from {}, not from you: the checkout was clean just before. You can discard them, then click Resolve in VS Code again. Reason: {}",
                self.base,
                reason_text(&e)
            ),
            files: left,
        }
    }

    /// The commit to merge and the files it conflicts in, once nothing in the
    /// checkout can be lost. Only looks, apart from the fetch.
    async fn merge_to_start(
        &self,
        state: &AppState,
        warnings: &mut Vec<String>,
    ) -> Result<(String, Vec<String>), AppError> {
        if let Err(e) = checkout_git::fetch_branch(&self.repo, &self.base).await {
            let warning = format!(
                "Could not get the latest {} from origin, so the merge uses the one fetched before. Reason: {}",
                self.base,
                reason_text(&e)
            );
            warn_user(state, &self.card.id, warnings, warning).await;
        }
        // Again: the fetch can take minutes, and the user works in the checkout.
        self.ensure_ready().await?;

        let base = &self.base;
        let theirs = checkout_git::remote_tip(&self.repo, base).await?.ok_or_else(|| {
            AppError::Conflict(format!(
                "There is no origin/{base} to merge. Run `git fetch origin {base}` in the checkout, then click Resolve in VS Code again."
            ))
        })?;
        let preview = checkout_merge::preview_merge(&self.repo, &self.tip, &theirs).await?;
        if preview.clean {
            return Err(AppError::Conflict(format!(
                "The spec branch no longer conflicts with {base}. Click Back to review, then Create PR."
            )));
        }
        let files = checkout_merge::ignored_in_the_way(&self.repo, &preview.tree).await?;
        if !files.is_empty() {
            return Err(AppError::Precondition {
                code: IGNORED_FILES,
                message: format!("Git ignores these files of yours, and the merge would replace them with the ones in {base}. Move or rename them, then click Resolve in VS Code again."),
                files,
            });
        }
        Ok((theirs, preview.conflicts))
    }

    /// The checkout is clean, on the spec branch, at the card's last commit.
    async fn ensure_ready(&self) -> Result<(), AppError> {
        checkout_git::ensure_on_branch(&self.repo, &self.branch, None).await?;
        let head = checkout_git::head_sha(&self.repo).await?;
        if head != self.tip {
            spec_chain::ensure_has_commit(&self.repo, &self.tip, &head).await?;
            return Err(head_moved(format!(
                "The spec branch has commits made after the card's last one ({}). Click Conflicts resolved if they finish the merge, or Back to review to see them first.",
                short_sha(&self.tip)
            )));
        }
        let files = checkout_git::dirty_files(&self.repo).await?;
        if !files.is_empty() {
            return Err(AppError::Precondition {
                code: checkout_git::DIRTY_TREE,
                message: "The checkout has uncommitted changes, so the merge can't start. Stash them or move them out of the checkout, then click Resolve in VS Code again.".to_string(),
                files,
            });
        }
        let files = checkout_git::hidden_edits(&self.repo).await?;
        if !files.is_empty() {
            return Err(AppError::Precondition {
                code: HIDDEN_CHANGES,
                message: "You changed these files, but git was told to take them as unchanged, so the merge could replace them without a warning. Keep a copy of them outside the checkout. Run `git update-index --no-assume-unchanged <file>` for each one, so that git sees the changes, and stash them. Then click Resolve in VS Code again.".to_string(),
                files,
            });
        }
        Ok(())
    }
}

// ============================================================================
// Conflicts resolved
// ============================================================================

/// How the user resolved the conflicts.
enum Resolution {
    /// The merge of `theirs` is in progress, with nothing left but to stage
    /// `to_stage` and commit it.
    InProgress { theirs: String, to_stage: Vec<String> },
    /// The user committed on the spec branch, which is at `sha`: the merge, or
    /// what else they thought would do.
    Committed { sha: String },
}

/// What Conflicts resolved did before the PR is created.
pub(crate) struct Resolved {
    /// The start of a sentence, such as `Your merge is committed (abc1234)`.
    pub(crate) done: String,
    /// For the user, whatever happens to the PR.
    pub(crate) warnings: Vec<String>,
}

/// Conflicts resolved on the PR card: commits the merge in progress, or takes
/// what the user committed, then creates the PR as Create PR does (which looks
/// for conflicts again: the base may have moved on).
///
/// Refused, with the card untouched, while there is something left to resolve.
/// Then the card is claimed ([`Conflicted::claim`]):
/// - the merge can't be committed: back in `merge_conflicts` with the reason,
///   the merge still in progress;
/// - the merge is committed and recorded: whatever the PR ends in, the card
///   goes on from that commit.
pub(crate) async fn resolve(state: &AppState, card: Task) -> Result<Json<Value>, AppError> {
    let at = Conflicted::load(state, card).await?;
    let resolution = at.resolution().await.map_err(readable)?;
    let state = state.clone();
    tasks::detached("Finishing the merge", async move { at.finish(&state, resolution).await })
        .await
        .map(Json)
}

impl Conflicted {
    /// What the checkout holds of the merge. Only looks; anything left to do is
    /// refused with what it is.
    async fn resolution(&self) -> Result<Resolution, AppError> {
        checkout_git::ensure_on_branch(&self.repo, &self.branch, None).await?;
        let head = checkout_git::head_sha(&self.repo).await?;
        spec_chain::ensure_has_commit(&self.repo, &self.tip, &head).await?;
        match checkout_git::merge_head(&self.repo).await? {
            Some(theirs) if head == self.tip => {
                let conflicted = self.files_of(&theirs).await;
                let left = checkout_merge::merge_leftovers(&self.repo, &conflicted).await?;
                left.ensure_resolved()?;
                Ok(Resolution::InProgress { theirs, to_stage: left.to_stage })
            }
            Some(_) => Err(head_moved(
                "The merge in progress is on top of commits made after the card's last one. Commit it in VS Code, then click Conflicts resolved again.".to_string(),
            )),
            None if head == self.tip => Err(self.no_merge().await?),
            None => self.committed(head).await,
        }
    }

    /// The conflicted files of the merge of `theirs`. The card has those of the
    /// merge it knows about, and the user may have started another.
    async fn files_of(&self, theirs: &str) -> Vec<String> {
        match checkout_merge::preview_merge(&self.repo, &self.tip, theirs).await {
            Ok(preview) => preview.conflicts,
            Err(e) => {
                warn!(task_id = %self.card.id, error = %e, "Could not list the conflicts of the merge in progress");
                card_files(&self.card)
            }
        }
    }

    /// Why there is nothing to finish. Changes without a merge are what
    /// `git merge --quit` and a switch to another branch and back leave.
    async fn no_merge(&self) -> Result<AppError, AppError> {
        let changes = checkout_git::dirty_files(&self.repo).await?;
        Ok(AppError::Conflict(if changes.is_empty() {
            format!(
                "There is no merge to finish: {} is not merged into the spec branch yet. Click Resolve in VS Code to start it.",
                self.base
            )
        } else {
            "The checkout has uncommitted changes, but no merge in progress. If they are your resolution, commit them in VS Code, then click Conflicts resolved again. If not, stash them, then click Resolve in VS Code to start the merge.".to_string()
        }))
    }

    /// The user committed on the spec branch, which is at `head`. Whether that
    /// resolves the conflicts is for the next check before the PR to say.
    async fn committed(&self, head: String) -> Result<Resolution, AppError> {
        let files = checkout_git::dirty_files(&self.repo).await?;
        if !files.is_empty() {
            return Err(AppError::Precondition {
                code: checkout_git::DIRTY_TREE,
                message: "The merge is committed, but the checkout has other uncommitted changes. Commit the ones that belong to the PR and stash the rest, then click Conflicts resolved again.".to_string(),
                files,
            });
        }
        Ok(Resolution::Committed { sha: head })
    }

    /// Claims the card, commits and records the merge, and creates the PR.
    async fn finish(self, state: &AppState, resolution: Resolution) -> Result<Value, AppError> {
        self.claim(state).await?;
        let (at, own) = (self.clone(), state.clone());
        let resolved = match caught(async move { at.commit(&own, resolution).await }).await {
            Ok(resolved) => resolved,
            Err(e) => {
                let refusal = self.not_finished(e).await;
                return Err(self.give_back(state, refusal).await);
            }
        };
        let (id, spec_id) = (self.card.id.clone(), self.chain.spec.id.clone());
        state.data_emitter.emit_change("task", "updated", Some(&id));
        state.data_emitter.emit_change("spec", "updated", Some(&spec_id));

        let opening = tasks::push_and_open_spec_pr(state.clone(), self.chain, self.card, self.base);
        tasks::open_claimed_pr(state, &id, &spec_id, Some(resolved), opening).await
    }

    /// Commits the merge, unless the user did, and records it on the claimed
    /// card.
    async fn commit(&self, state: &AppState, resolution: Resolution) -> Result<Resolved, AppError> {
        let (sha, by_user) = match resolution {
            Resolution::Committed { sha } => (sha, true),
            Resolution::InProgress { theirs, to_stage } => {
                let message = format!("Merge {} into {}", self.base, self.branch);
                let tip = &self.tip;
                let merged =
                    checkout_merge::commit_merge(&self.repo, &self.branch, tip, &theirs, &to_stage, &message).await?;
                (merged, false)
            }
        };
        let tip = spec_chain::tip_at(&self.chain, &self.repo, &sha).await;
        let id = self.card.id.clone();
        state
            .db
            .call(move |conn| spec_chain_service::record_pr_merge(conn, &id, &tip))
            .await?;

        let short = short_sha(&sha);
        if !by_user {
            info!(task_id = %self.card.id, commit = %sha, "Committed the merge of the base branch");
            let merged = format!("Conflicts resolved: the merge is committed on the spec branch ({short}).");
            state.sse_emitter.emit_log(&self.card.id, "info", &merged, None).await;
            return Ok(Resolved { done: format!("Your merge is committed ({short})"), warnings: vec![] });
        }
        spec_chain::log_recorded_commits(state, &self.card.id, &sha).await;
        let mut warnings = vec![];
        let marked = checkout_merge::files_with_markers(&self.repo, &sha, &card_files(&self.card)).await;
        if !marked.is_empty() {
            let warning = format!(
                "These files had conflicts, and you committed them with conflict markers: {}. If you did not mean to, fix them in another commit, and push it if the PR is already created.",
                spec_chain::list_files(&marked)
            );
            warn_user(state, &self.card.id, &mut warnings, warning).await;
        }
        Ok(Resolved { done: format!("Your commits up to {short} are recorded"), warnings })
    }

    /// Why the merge was not committed or not recorded, and what to do: `e` says
    /// it when it is a refusal.
    async fn not_finished(&self, e: AppError) -> AppError {
        let merging = merge_in_progress(&self.repo, &self.branch).await.ok().flatten().is_some();
        match e {
            AppError::Precondition { .. } => e,
            _ if merging => AppError::Conflict(format!(
                "The merge could not be committed. It is still in progress in your checkout, with your changes. Fix the problem, then click Conflicts resolved again. Reason: {}",
                reason_text(&e)
            )),
            _ => AppError::Conflict(format!(
                "The merge could not be finished. Click Conflicts resolved to go on from where it stopped. Reason: {}",
                reason_text(&e)
            )),
        }
    }
}

// ============================================================================
// Back to review
// ============================================================================

/// POST /api/tasks/:id/back-to-review - Back to review.
///
/// The card awaits review again with no conflicts on it: the chat takes a
/// change request and Create PR looks for conflicts again. Works without a
/// checkout and while another spec runs. Refused while a merge is in progress
/// on the spec branch: every later action would stop at its files.
///
/// Commits the user made on the spec branch, such as the merge, are recorded on
/// the card in the same step ([`spec_chain_service::back_to_review`]).
pub(crate) async fn back_to_review(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    info!(id = %id, "POST /tasks/:id/back-to-review");
    let card = conflicted_card(&state, &id).await?;
    let chain = load_chain(&state, &card).await?;
    let commits = match chain.workspace() {
        Ok((repo, branch)) => {
            if merge_in_progress(repo, branch).await?.is_some() {
                return Err(AppError::Precondition {
                    code: checkout_git::MERGE_IN_PROGRESS,
                    message: "A merge is in progress in your checkout. Finish it and click Conflicts resolved. To give it up and lose what you resolved, run `git merge --abort` in the checkout, then click Back to review again.".to_string(),
                    files: vec![],
                });
            }
            user_commits(&state, &chain, repo, branch).await?
        }
        Err(_) => None,
    };

    let (card_id, spec_id) = (id.clone(), chain.spec.id.clone());
    let sha = commits.as_ref().map(|tip| tip.commit_sha.clone());
    state
        .db
        .call(move |conn| spec_chain_service::back_to_review(conn, &card_id, commits.as_ref()))
        .await?;
    if let Some(sha) = sha {
        spec_chain::log_recorded_commits(&state, &id, &sha).await;
    }
    spec_chain::task_changed(&state, &spec_id, &id, "awaiting_review").await;
    Ok(Json(json!({ "status": "awaiting_review" })))
}

/// What the spec `branch` has after the card's last commit, if anything. Reads
/// the branch, whatever the checkout is on. A branch that no longer has that
/// commit is for the next action on the card to refuse.
async fn user_commits(
    state: &AppState,
    chain: &Chain,
    repo: &FsPath,
    branch: &str,
) -> Result<Option<PrTip>, AppError> {
    let spec_id = chain.spec.id.clone();
    let tip = state.db.call(move |conn| spec_chain_service::pr_tip(conn, &spec_id)).await?;
    let Some(tip) = tip else { return Ok(None) };
    if !checkout_git::branch_exists(repo, branch).await? {
        return Ok(None);
    }
    let head = checkout_git::resolve_base(repo, branch).await?;
    if head == tip || !checkout_git::is_ancestor(repo, &tip, &head).await? {
        return Ok(None);
    }
    Ok(Some(spec_chain::tip_at(chain, repo, &head).await))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflicts_are_told_with_and_without_files() {
        let (message, error) = conflict_texts("main", 2, None);
        assert_eq!(
            message,
            "The PR was not created: the spec branch conflicts with main in 2 files. Click Resolve in VS Code to merge main and fix the conflicts."
        );
        assert_eq!(
            error,
            "The spec branch conflicts with main in 2 files. Nothing was pushed, and your checkout was not changed."
        );

        // Git names no file for some conflicts.
        let (message, error) = conflict_texts("develop", 0, Some("Your merge is committed (0123456)"));
        assert_eq!(
            message,
            "Your merge is committed (0123456), but the spec branch still conflicts with develop. Click Resolve in VS Code to merge develop and fix the conflicts."
        );
        assert_eq!(
            error,
            "Your merge is committed (0123456), but the spec branch still conflicts with develop. Nothing was pushed."
        );
    }
}
