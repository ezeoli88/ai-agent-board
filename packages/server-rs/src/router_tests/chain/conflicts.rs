//! The spec PR's conflicts with its base branch: Create PR finds them, Resolve
//! in VS Code starts the merge, Conflicts resolved finishes it, Back to review
//! leaves it; and open-editor. `origin` is a local bare repo whose path looks
//! like a GitHub repository, no PR provider is reached and VS Code is never
//! started.

use super::*;
use crate::services::checkout_merge;
use crate::services::editor_service::test_support::{times_opened, vscode_is_missing_for};

const FILE: &str = "src/t1.rs";

/// A spec PR card whose branch can't be merged into `origin`'s `main`: both
/// added [`FILE`].
struct Fixture {
    state: AppState,
    repo: TestRepo,
    _origin: TestRepo,
    /// Somebody else's checkout, which pushes to `origin`'s `main`.
    colleague: TestRepo,
    spec_id: String,
    t1: Task,
    card_id: String,
    branch: String,
    /// The card's last commit.
    tip: String,
    /// `origin`'s `main`.
    theirs: String,
}

/// What [`Fixture::everything`] reads.
#[derive(Debug, PartialEq)]
struct Everything {
    chain: Snapshot,
    card: serde_json::Value,
    /// The branches, the index and [`FILE`].
    checkout: Vec<String>,
    merge_head: Option<String>,
    pushed: Option<String>,
    opened: usize,
}

impl Fixture {
    /// The card awaits review. `origin`'s `main` has one commit since the spec
    /// branch was created, which the checkout has not fetched.
    async fn reviewing() -> Self {
        let repo = TestRepo::new();
        let origin = TestRepo::new_github_bare();
        repo.git(&["remote", "add", "origin", &origin.url()]);
        repo.git(&["push", "-q", "origin", "main"]);
        let colleague = TestRepo::new();
        colleague.git(&["remote", "add", "origin", &origin.url()]);
        colleague.git(&["fetch", "-q", "origin"]);
        colleague.git(&["switch", "-q", "-c", "work", "origin/main"]);

        let state = chain_state(&repo).await;
        state
            .db
            .call(|conn| {
                crate::services::secrets_service::save_secret(conn, "github_token", Some("github"), "test-token", None)
            })
            .await
            .unwrap();
        let (spec_id, t1, card, tip) = reviewing_card(&state, &repo).await;
        let branch = current_branch(&repo);
        let mut it = Self {
            state,
            repo,
            _origin: origin,
            colleague,
            spec_id,
            t1,
            card_id: card.id,
            branch,
            tip,
            theirs: String::new(),
        };
        it.theirs = it.push_to_main(&[(FILE, "theirs\n"), ("theirs.txt", "only on main\n")]);
        it
    }

    /// The card is in `merge_conflicts`, as Create PR leaves it.
    async fn conflicted() -> Self {
        let it = Self::reviewing().await;
        let (status, body) = it.post("approve").await;
        assert_eq!((status, body["status"].as_str()), (StatusCode::OK, Some("merge_conflicts")), "{body}");
        it
    }

    /// Resolve in VS Code was clicked: the merge is in progress.
    async fn merging() -> Self {
        let it = Self::conflicted().await;
        let (status, body) = it.post("start-merge").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(it.merge_head().as_deref(), Some(it.theirs.as_str()));
        it
    }

    /// The colleague commits `files` on `origin`'s `main`. Returns the commit.
    fn push_to_main(&self, files: &[(&str, &str)]) -> String {
        for (path, text) in files {
            self.colleague.write(path, text);
        }
        let sha = self.colleague.commit("Theirs");
        self.colleague.git(&["push", "-q", "origin", "work:main"]);
        sha
    }

    async fn post(&self, action: &str) -> (StatusCode, serde_json::Value) {
        post_task(&self.state, &self.card_id, action, None).await
    }

    async fn card(&self) -> Task {
        load_task(&self.state, &self.card_id).await
    }

    fn files_of(card: &Task) -> Vec<String> {
        serde_json::from_str(card.conflict_files.as_deref().expect("no conflict files")).unwrap()
    }

    fn merge_head(&self) -> Option<String> {
        std::fs::read_to_string(self.repo.path().join(".git/MERGE_HEAD")).ok().map(|sha| sha.trim().to_string())
    }

    /// Where the spec branch is on `origin`.
    fn pushed(&self) -> Option<String> {
        // The option is for the tests that break the fetch.
        let spec_branch = format!("refs/heads/{}", self.branch);
        let refs = self.repo.git(&["ls-remote", "--upload-pack=git-upload-pack", "origin", &spec_branch]);
        refs.split_whitespace().next().map(str::to_string)
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.repo.path().join(path)).unwrap()
    }

    /// `origin` takes a push but no fetch.
    fn break_fetch(&self) {
        self.repo.append_config("[remote \"origin\"]\n\tuploadpack = agent-board-no-such-command\n");
    }

    /// A script that stops git where it runs until [`Self::let_go`], or for
    /// about 30 seconds.
    fn held_script(&self) -> String {
        let git_dir = self.repo.path().join(".git").display().to_string().replace('\\', "/");
        format!("touch '{git_dir}/held'; i=0; while [ ! -e '{git_dir}/go' ] && [ $i -lt 30 ]; do sleep 1; i=$((i+1)); done")
    }

    /// Holds the next fetch ([`Self::held_script`]).
    fn hold_fetch(&self) {
        let script = self.held_script();
        self.repo.append_config(&format!("[remote \"origin\"]\n\tuploadpack = \"{script}; git-upload-pack\"\n"));
    }

    async fn held(&self) {
        wait_until("git to be held", || async { self.repo.path().join(".git/held").exists() }).await;
    }

    fn let_go(&self) {
        self.repo.write(".git/go", "");
    }

    /// The card's commits from now on: the ones after `self.tip` are the
    /// server's and recorded.
    async fn record_tip(&self, sha: &str) {
        self.sql("UPDATE tasks SET commit_sha = ?2 WHERE id = ?1", &[&self.card_id, sha]).await;
    }

    async fn sql(&self, statement: &'static str, values: &[&str]) {
        let values: Vec<String> = values.iter().map(|value| value.to_string()).collect();
        self.state
            .db
            .call(move |conn| {
                conn.execute(statement, rusqlite::params_from_iter(values))?;
                Ok(())
            })
            .await
            .unwrap();
    }

    /// Another spec of the repository runs its chain.
    async fn run_another_chain(&self) {
        let running = UpdateSpecInput {
            stage: Some(SpecStage::Sent),
            status: Some(SpecStatus::Generating),
            ..Default::default()
        };
        seed_spec(&self.state, running).await;
    }

    /// The repository is no longer checked out on this machine.
    async fn lose_the_checkout(&self) {
        self.sql("UPDATE repositories SET url = 'https://github.com/acme/app' WHERE id = ?1", &["repo-1"]).await;
    }

    async fn logs(&self) -> Vec<String> {
        events(&self.state.sse_emitter.get_history(&self.card_id).await, SSEEventType::Log, "message")
    }

    async fn statuses(&self) -> Vec<String> {
        statuses(&self.state, &self.card_id).await
    }

    async fn errors(&self) -> Vec<String> {
        errors(&self.state, &self.card_id).await
    }

    /// Everything an action that is refused must leave as it was.
    async fn everything(&self) -> Everything {
        Everything {
            chain: snapshot(&self.state, &self.repo, &self.spec_id).await,
            card: serde_json::to_value(self.card().await).unwrap(),
            checkout: vec![
                self.repo.git(&["for-each-ref", "refs/heads"]),
                self.repo.git(&["ls-files", "--stage"]),
                self.read(FILE),
            ],
            merge_head: self.merge_head(),
            pushed: self.pushed(),
            opened: times_opened(self.repo.path()),
        }
    }

    /// Asserts that `action` is refused (409) with `code`, `message` and
    /// `files`, and changes nothing: the card's status is never touched.
    async fn assert_refused(&self, action: &str, code: Option<&str>, message: &str, files: &[&str]) {
        let before = self.everything().await;
        let statuses = self.statuses().await;

        let (status, body) = self.post(action).await;

        assert_refusal(action, status, &body, code, message, files);
        assert_eq!(self.everything().await, before, "{action} was refused");
        assert_eq!(self.statuses().await, statuses, "{action}");
        assert_eq!(self.errors().await, Vec::<String>::new(), "{action}");
    }

    /// [`Self::assert_refused`] for a refusal that comes once `action` has the
    /// card: it is back in `merge_conflicts` with the reason on it, for a page
    /// that did not wait for the answer. Nothing else changes.
    async fn assert_given_back(&self, action: &str, code: Option<&str>, message: &str, files: &[&str]) {
        let before = self.everything().await;
        let from = self.statuses().await.len();

        let (status, body) = self.post(action).await;

        assert_refusal(action, status, &body, code, message, files);
        let reason = match files {
            [] => message.to_string(),
            files => format!("{message} Files: {}.", files.join(", ")),
        };
        let mut after = self.everything().await;
        assert_eq!(after.card["error"], reason, "{action}");
        for field in ["error", "updated_at"] {
            after.card[field] = before.card[field].clone();
        }
        assert_eq!(after, before, "{action} was refused");
        assert_eq!(self.statuses().await[from..], ["approved", "merge_conflicts"], "{action}");
        assert!(self.logs().await.contains(&reason), "{action}");
        assert_eq!(self.errors().await, Vec::<String>::new(), "{action}");
    }

    /// The PR exists, from the merge commit `sha` of the card's last commit and
    /// `origin`'s `main`, and what the card and its spec keep follows it.
    async fn assert_pr_created_from(&self, sha: &str) {
        let card = self.card().await;
        assert_eq!((card.status, card.error, card.conflict_files), (TaskStatus::PrCreated, None, None));
        assert_eq!(card.commit_sha.as_deref(), Some(sha));
        assert!(card.pr_url.is_some());
        assert_eq!(head(&self.repo), sha);
        assert_eq!(self.pushed().as_deref(), Some(sha));
        assert_eq!(self.repo.git(&["status", "--porcelain"]), "");
        let parents = self.repo.git(&["show", "-s", "--format=%P", sha]);
        assert_eq!(parents, format!("{} {}", self.tip, self.theirs));

        // Only the spec's own changes: not what came with the base.
        assert_eq!(card.base_commit.as_deref(), Some(self.theirs.as_str()));
        let spec = load_spec(&self.state, &self.spec_id).await;
        assert_eq!(spec.base_commit.as_deref(), Some(self.theirs.as_str()));
        assert_eq!((spec.stage, spec.status), (SpecStage::Sent, SpecStatus::Ready));
        let changes: serde_json::Value = serde_json::from_str(card.changes_data.as_deref().unwrap()).unwrap();
        let files: Vec<&str> =
            changes["files"].as_array().unwrap().iter().filter_map(|f| f["path"].as_str()).collect();
        assert_eq!(files, [FILE], "{changes}");
        assert!(changes["diff"].as_str().unwrap().contains("+done"), "{changes}");
    }
}

/// A 409 with exactly this `code`, `message` and `files` (sorted).
fn assert_refusal(
    action: &str,
    status: StatusCode,
    body: &serde_json::Value,
    code: Option<&str>,
    message: &str,
    files: &[&str],
) {
    assert_eq!(status, StatusCode::CONFLICT, "{action}: {body}");
    assert_eq!(body["message"], message, "{action}");
    assert_eq!(body["code"].as_str(), code, "{action}: {body}");
    let mut named: Vec<&str> = body["details"]
        .as_array()
        .map(|details| details.iter().filter_map(|d| d["message"].as_str()).collect())
        .unwrap_or_default();
    named.sort();
    assert_eq!(named, files, "{action}: {body}");
}

const BUSY: &str = "The merge of this PR is being started or finished right now. Wait for it to end, then try again.";

fn recorded_commits(sha: &str) -> String {
    format!("Recorded your commits up to {}.", &sha[..7])
}

// ---------------------------------------------------------------- Create PR

#[tokio::test]
async fn create_pr_with_conflicts_pushes_nothing_and_changes_nothing() {
    let it = Fixture::reviewing().await;
    let before = it.everything().await;
    let mut changes = it.state.data_emitter.subscribe();

    let (status, body) = it.post("approve").await;

    let message = "The PR was not created: the spec branch conflicts with main in 1 file. Click Resolve in VS Code to merge main and fix the conflicts.";
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "status": "merge_conflicts", "conflict_files": [FILE], "message": message }));
    let card = it.card().await;
    assert_eq!(card.status, TaskStatus::MergeConflicts);
    assert_eq!(Fixture::files_of(&card), [FILE]);
    assert_eq!(
        card.error.as_deref(),
        Some("The spec branch conflicts with main in 1 file. Nothing was pushed, and your checkout was not changed.")
    );
    assert_eq!(card.target_branch, "main", "the title of the dashboard's section");
    let spec = load_spec(&it.state, &it.spec_id).await;
    assert_eq!((spec.stage, spec.status), (SpecStage::Sent, SpecStatus::Ready));

    // The branches, the index, the files and origin are as they were.
    let after = it.everything().await;
    assert_eq!(after.chain.changes, "");
    assert_eq!((&after.chain.branch, &after.chain.head), (&before.chain.branch, &before.chain.head));
    assert_eq!(after.checkout, before.checkout);
    assert_eq!((after.merge_head, after.pushed, after.opened), (None, None, 0));

    // An `error` event would show as a failed task.
    assert_eq!(it.errors().await, Vec::<String>::new());
    assert_eq!(it.statuses().await.last().map(String::as_str), Some("merge_conflicts"));
    assert!(it.logs().await.contains(&message.to_string()));
    let seen = drain(&mut changes);
    assert!(seen.contains(&("task".into(), "updated".into(), it.card_id.clone())), "{seen:?}");
    assert!(seen.contains(&("spec".into(), "updated".into(), it.spec_id.clone())), "{seen:?}");
}

#[tokio::test]
async fn create_pr_without_conflicts_pushes_the_branch_and_creates_the_pr() {
    let it = Fixture::reviewing().await;
    // Main has only other changes now, which merge on their own.
    std::fs::remove_file(it.colleague.path().join(FILE)).unwrap();
    it.push_to_main(&[("other.txt", "theirs\n")]);

    let (status, body) = it.post("approve").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    let url = format!("https://example.invalid/main...{}", it.branch);
    assert_eq!(body, json!({ "status": "approved", "pr_url": url }));
    let card = it.card().await;
    assert_eq!((card.status, card.pr_url, card.pr_number), (TaskStatus::PrCreated, Some(url), Some(7)));
    assert_eq!((card.conflict_files, card.error), (None, None));
    assert_eq!(it.pushed().as_deref(), Some(it.tip.as_str()));
    assert_eq!((head(&it.repo), it.repo.git(&["status", "--porcelain"])), (it.tip.clone(), String::new()));
}

#[tokio::test]
async fn create_pr_goes_on_when_the_conflicts_cannot_be_checked() {
    let it = Fixture::reviewing().await;
    it.break_fetch();

    let (status, body) = it.post("approve").await;

    assert_eq!((status, body["status"].as_str()), (StatusCode::OK, Some("approved")), "{body}");
    assert_eq!(it.card().await.status, TaskStatus::PrCreated);
    assert_eq!(it.pushed().as_deref(), Some(it.tip.as_str()));
    let history = it.state.sse_emitter.get_history(&it.card_id).await;
    let warning = history
        .iter()
        .find(|e| e.event_type == SSEEventType::Log && e.data["level"] == "warn")
        .expect("no warning");
    let text = warning.data["message"].as_str().unwrap();
    assert!(
        text.starts_with("The check for conflicts with main was skipped, and the PR goes on without it. Reason: Fetch failed: "),
        "{text}"
    );
    assert!(text.contains("agent-board-no-such-command"), "{text}");
    // No screen shows the log: the answer has it too.
    assert_eq!(body["warnings"], json!([text]));
}

/// What made the PR fail is often the user's to fix, with a commit.
#[tokio::test]
async fn create_pr_takes_the_commits_made_after_it_failed() {
    let it = Fixture::merging().await;
    it.repo.write(FILE, "done\ntheirs\n");
    it.repo.hook("pre-push", "echo 'tests fail' >&2\nexit 1\n");
    let (status, body) = it.post("resolve-conflicts").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    it.repo.hook("pre-push", "exit 0\n");

    // Not until they are committed.
    it.repo.write("fix.txt", "fixed\n");
    let uncommitted = "The checkout has uncommitted changes. Commit or stash them first.";
    it.assert_refused("approve", Some("DIRTY_TREE"), uncommitted, &["fix.txt"]).await;
    let fix = it.repo.commit("Fix the tests");

    let (status, body) = it.post("approve").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    let url = format!("https://example.invalid/main...{}", it.branch);
    assert_eq!(body, json!({ "status": "approved", "pr_url": url }));
    let card = it.card().await;
    assert_eq!((card.status, card.error), (TaskStatus::PrCreated, None));
    assert_eq!(card.commit_sha.as_deref(), Some(fix.as_str()));
    assert_eq!(card.base_commit.as_deref(), Some(it.theirs.as_str()));
    let changes: serde_json::Value = serde_json::from_str(card.changes_data.as_deref().unwrap()).unwrap();
    let files: Vec<&str> = changes["files"].as_array().unwrap().iter().filter_map(|f| f["path"].as_str()).collect();
    assert_eq!(files, ["fix.txt", FILE], "{changes}");
    assert_eq!(it.pushed(), Some(fix.clone()));
    assert!(it.logs().await.contains(&recorded_commits(&fix)));
}

#[tokio::test]
async fn create_pr_needs_the_cards_last_commit_on_the_branch() {
    let it = Fixture::reviewing().await;
    it.repo.write("more.txt", "more\n");
    let last = server_commit(&it.repo, &it.tip, "Review changes: more").await;
    it.record_tip(&last).await;
    // The branch was put back by hand, then it went on from there.
    it.repo.git(&["switch", "-q", "main"]);
    it.repo.git(&["update-ref", &format!("refs/heads/{}", it.branch), &it.tip]);
    it.repo.git(&["switch", "-q", &it.branch]);
    it.repo.write("mine.txt", "mine\n");
    it.repo.commit("Mine");

    let message = format!(
        "The spec branch no longer has the card's last commit ({0}). Put the branch back at {0}, then try again.",
        &last[..7]
    );
    it.assert_refused("approve", Some("HEAD_MOVED"), &message, &[]).await;
}

/// A repository cloned with its token in the url.
#[tokio::test]
async fn the_credentials_of_origin_are_never_shown() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let it = Fixture::reviewing().await;
    // A server in this process that takes no credentials: git then names the
    // ones it used in what it says.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let _ = stream.read(&mut [0; 4096]).await;
            let refused = "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"x\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(refused.as_bytes()).await;
        }
    });
    let url = format!("http://ghp_SECRET@127.0.0.1:{port}/github.com/acme/app");
    it.repo.git(&["remote", "set-url", "origin", &url]);
    it.repo.append_config("[credential]\n\thelper = \"\"\n[http]\n\tproxy = \"\"\n");

    let (status, body) = it.post("approve").await;

    let logs = it.logs().await;
    let everywhere = format!("{body} {logs:?} {:?}", it.card().await);
    assert!(!everywhere.contains("SECRET"), "{everywhere}");
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let message = body["message"].as_str().unwrap();
    let shown = format!("'http://127.0.0.1:{port}'");
    assert!(message.starts_with("Failed to create PR: Push failed: ") && message.contains(&shown), "{message}");
    assert!(logs.iter().any(|log| log.contains("was skipped") && log.contains(&shown)), "{logs:?}");
}

// -------------------------------------------------------------- start-merge

#[tokio::test]
async fn resolve_in_vscode_starts_the_merge_and_opens_the_checkout() {
    let it = Fixture::conflicted().await;

    let (status, body) = it.post("start-merge").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    let path = it.repo.path().display().to_string();
    assert_eq!(body, json!({ "opened": true, "path": path, "conflict_files": [FILE] }));
    assert_eq!(times_opened(it.repo.path()), 1);
    // The merge is left to the user, on the spec branch.
    assert_eq!(it.merge_head().as_deref(), Some(it.theirs.as_str()));
    assert_eq!((current_branch(&it.repo), head(&it.repo)), (it.branch.clone(), it.tip.clone()));
    assert!(it.read(FILE).contains("<<<<<<< "), "{}", it.read(FILE));
    assert_eq!(it.read("theirs.txt"), "only on main\n");
    assert_eq!(it.pushed(), None);

    let card = it.card().await;
    assert_eq!(card.status, TaskStatus::MergeConflicts);
    assert_eq!(Fixture::files_of(&card), [FILE]);
    assert_eq!(
        card.error.as_deref(),
        Some("The merge of main into the spec branch is in progress in your checkout. Fix the conflicts in VS Code, then click Conflicts resolved.")
    );
    assert_eq!(load_spec(&it.state, &it.spec_id).await.status, SpecStatus::Ready);
    assert_eq!(it.errors().await, Vec::<String>::new());
}

#[tokio::test]
async fn resolve_in_vscode_again_only_opens_the_checkout() {
    let it = Fixture::merging().await;
    it.repo.write(FILE, "half done\n");
    it.repo.write("scratch.txt", "the user's\n");
    let before = it.everything().await;

    let (status, body) = it.post("start-merge").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!((&body["opened"], &body["conflict_files"]), (&json!(true), &json!([FILE])));
    let after = it.everything().await;
    assert_eq!(after.opened, before.opened + 1);
    assert_eq!(after, Everything { opened: after.opened, ..before });
}

#[tokio::test]
async fn the_merge_starts_without_vscode_and_says_so() {
    let it = Fixture::conflicted().await;
    vscode_is_missing_for(it.repo.path());

    let (status, body) = it.post("start-merge").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    let path = it.repo.path().display().to_string();
    let warning = format!(
        "VS Code's `code` command was not found in PATH. Add it to PATH and restart agent-board, or open this folder yourself: {path}"
    );
    let expected = json!({ "opened": false, "path": path, "conflict_files": [FILE], "warnings": [warning] });
    assert_eq!(body, expected);
    assert_eq!(it.merge_head().as_deref(), Some(it.theirs.as_str()));
    assert!(it.logs().await.contains(&warning));

    // The same when the merge is in progress already.
    assert_eq!(it.post("start-merge").await, (StatusCode::OK, expected));
}

#[tokio::test]
async fn the_merge_is_with_the_latest_base() {
    let it = Fixture::conflicted().await;
    it.repo.write("README.md", "# Spec\n");
    let tip = server_commit(&it.repo, &it.tip, "Review changes: readme").await;
    it.record_tip(&tip).await;
    // Main moved after Create PR looked, with one more conflict.
    let latest = it.push_to_main(&[("README.md", "# Main\n"), ("later.txt", "later\n")]);

    let (status, body) = it.post("start-merge").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["conflict_files"], json!(["README.md", FILE]));
    assert_eq!(Fixture::files_of(&it.card().await), ["README.md", FILE]);
    assert_eq!(it.merge_head(), Some(latest));
}

#[tokio::test]
async fn the_merge_uses_the_base_it_has_when_origin_does_not_answer() {
    let it = Fixture::conflicted().await;
    it.push_to_main(&[("later.txt", "later\n")]);
    it.break_fetch();

    let (status, body) = it.post("start-merge").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(it.merge_head().as_deref(), Some(it.theirs.as_str()));
    let logs = it.logs().await;
    let warned = "Could not get the latest main from origin, so the merge uses the one fetched before. Reason: Fetch failed: ";
    let warning = logs.iter().find(|l| l.starts_with(warned)).unwrap_or_else(|| panic!("{logs:?}"));
    assert_eq!(body["warnings"], json!([warning]));
    assert_eq!(body["opened"], true);
}

/// Resolve in VS Code holds the card, and by it the checkout, from the click to
/// the end, also when the page is reloaded meanwhile.
#[tokio::test]
async fn nothing_else_starts_while_the_merge_does() {
    let it = Fixture::conflicted().await;
    let other = seed_spec(&it.state, sendable(1)).await;
    let from = it.statuses().await.len();
    it.hold_fetch();

    tokio::select! {
        answer = it.post("start-merge") => panic!("the fetch was not held: {answer:?}"),
        _ = it.held() => {}
    }

    // That request is gone; its card is still taken.
    let card = it.card().await;
    assert_eq!((card.status.clone(), card.error.as_deref()), (TaskStatus::Approved, None));
    assert_eq!(Fixture::files_of(&card), [FILE], "what the page shows meanwhile");
    for action in ["start-merge", "resolve-conflicts", "back-to-review", "approve"] {
        it.assert_refused(action, None, BUSY, &[]).await;
    }
    let before = it.everything().await;
    let request = Some(json!({ "message": "Rename it" }));
    let (status, body) = post_task(&it.state, &it.card_id, "feedback", request).await;
    assert_refusal("feedback", status, &body, None, BUSY, &[]);
    let (status, body) = post_send(&it.state, &other).await;
    let message = "The merge of another spec's PR is being started or finished in this repository's checkout. Try again when it ends.";
    assert_refusal("send", status, &body, Some("CHAIN_RUNNING"), message, &[]);
    assert_eq!(it.everything().await, before);

    it.let_go();
    wait_until("the merge to be opened", || async { times_opened(it.repo.path()) == 1 }).await;
    let card = it.card().await;
    assert_eq!(card.status, TaskStatus::MergeConflicts);
    assert!(card.error.unwrap().starts_with("The merge of main into the spec branch is in progress"));
    assert_eq!(it.merge_head().as_deref(), Some(it.theirs.as_str()));
    assert_eq!(it.statuses().await[from..], ["approved", "merge_conflicts"]);
    assert_eq!(it.errors().await, Vec::<String>::new());
}

/// The user goes on working while the base branch is fetched.
#[tokio::test]
async fn the_merge_looks_at_the_checkout_again_after_the_fetch() {
    let it = Fixture::conflicted().await;
    it.hold_fetch();

    let ((status, body), _) = tokio::join!(it.post("start-merge"), async {
        it.held().await;
        it.repo.write("notes.txt", "mine\n");
        it.let_go();
    });

    let message = "The checkout has uncommitted changes, so the merge can't start. Stash them or move them out of the checkout, then click Resolve in VS Code again.";
    assert_refusal("start-merge", status, &body, Some("DIRTY_TREE"), message, &["notes.txt"]);
    let card = it.card().await;
    assert_eq!((card.status, card.error), (TaskStatus::MergeConflicts, Some(format!("{message} Files: notes.txt."))));
    assert_eq!((it.merge_head(), it.read("notes.txt")), (None, "mine\n".to_string()));
}

#[tokio::test]
async fn the_merge_does_not_start_over_uncommitted_work() {
    let it = Fixture::conflicted().await;
    it.repo.write(FILE, "done, and more\n");
    it.repo.write("notes.txt", "mine\n");

    it.assert_refused(
        "start-merge",
        Some("DIRTY_TREE"),
        "The checkout has uncommitted changes, so the merge can't start. Stash them or move them out of the checkout, then click Resolve in VS Code again.",
        &["notes.txt", FILE],
    )
    .await;
}

/// `git status` does not show them, and a merge that git refuses to start, for
/// any reason, replaces them.
#[tokio::test]
async fn the_merge_never_replaces_changes_git_was_told_not_to_see() {
    let it = Fixture::conflicted().await;
    let committed = it.read("README.md");
    it.repo.git(&["update-index", "--assume-unchanged", "README.md"]);
    it.repo.write("README.md", "my settings\n");

    it.assert_refused(
        "start-merge",
        Some("HIDDEN_CHANGES"),
        "You changed these files, but git was told to take them as unchanged, so the merge could replace them without a warning. Keep a copy of them outside the checkout. Run `git update-index --no-assume-unchanged <file>` for each one, so that git sees the changes, and stash them. Then click Resolve in VS Code again.",
        &["README.md"],
    )
    .await;
    assert_eq!(it.read("README.md"), "my settings\n");

    // The mark alone does not stop it.
    it.repo.write("README.md", &committed);
    let (status, body) = it.post("start-merge").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(it.merge_head().as_deref(), Some(it.theirs.as_str()));
}

#[tokio::test]
async fn the_merge_starts_only_from_the_cards_last_commit() {
    let it = Fixture::conflicted().await;
    it.repo.git(&["switch", "-q", "main"]);
    it.repo.write(FILE, "done\n");
    let on_main = it.repo.commit("On main");
    let message = format!("The checkout is on main. Switch to {} first.", it.branch);
    for action in ["start-merge", "resolve-conflicts"] {
        it.assert_refused(action, Some("WRONG_BRANCH"), &message, &[]).await;
    }

    it.repo.git(&["switch", "-q", &it.branch]);
    it.repo.write("more.txt", "more\n");
    it.repo.commit("The user's");
    let message = format!(
        "The spec branch has commits made after the card's last one ({}). Click Conflicts resolved if they finish the merge, or Back to review to see them first.",
        &it.tip[..7]
    );
    it.assert_refused("start-merge", Some("HEAD_MOVED"), &message, &[]).await;

    // The branch was put somewhere else.
    it.repo.git(&["switch", "-q", "main"]);
    it.repo.git(&["update-ref", &format!("refs/heads/{}", it.branch), &on_main]);
    it.repo.git(&["switch", "-q", &it.branch]);
    let message = format!(
        "The spec branch no longer has the card's last commit ({0}). Put the branch back at {0}, then try again.",
        &it.tip[..7]
    );
    for action in ["start-merge", "resolve-conflicts"] {
        it.assert_refused(action, Some("HEAD_MOVED"), &message, &[]).await;
    }
}

#[tokio::test]
async fn the_merge_never_replaces_an_ignored_file() {
    let it = Fixture::conflicted().await;
    it.repo.write(".git/info/exclude", "theirs.txt\n");
    it.repo.write("theirs.txt", "my secrets\n");

    it.assert_given_back(
        "start-merge",
        Some("IGNORED_FILES"),
        "Git ignores these files of yours, and the merge would replace them with the ones in main. Move or rename them, then click Resolve in VS Code again.",
        &["theirs.txt"],
    )
    .await;

    assert_eq!(it.read("theirs.txt"), "my secrets\n");
}

#[tokio::test]
async fn nothing_is_merged_while_another_spec_runs() {
    let it = Fixture::conflicted().await;
    it.run_another_chain().await;
    for action in ["start-merge", "resolve-conflicts"] {
        let message = "Another spec is running in this repository's checkout.";
        it.assert_refused(action, Some("CHAIN_RUNNING"), message, &[]).await;
    }
}

#[tokio::test]
async fn no_merge_starts_when_the_conflicts_are_gone() {
    let it = Fixture::conflicted().await;
    std::fs::remove_file(it.colleague.path().join(FILE)).unwrap();
    it.push_to_main(&[]);

    let message = "The spec branch no longer conflicts with main. Click Back to review, then Create PR.";
    it.assert_given_back("start-merge", None, message, &[]).await;

    // And that works.
    assert_eq!(it.post("back-to-review").await.0, StatusCode::OK);
    let (status, body) = it.post("approve").await;
    assert_eq!((status, body["status"].as_str()), (StatusCode::OK, Some("approved")), "{body}");
}

#[tokio::test]
async fn a_merge_that_git_refuses_to_start_says_why() {
    let it = Fixture::conflicted().await;
    let before = it.everything().await;
    it.repo.write(".git/index.lock", "");

    let (status, body) = it.post("start-merge").await;

    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let message = body["message"].as_str().unwrap();
    assert!(message.starts_with("Could not start the merge: ") && message.contains("index"), "{message}");
    let after = it.everything().await;
    assert_eq!((&after.card["status"], &after.card["error"]), (&json!("merge_conflicts"), &json!(message)));
    assert_eq!((after.chain, after.checkout, after.merge_head), (before.chain, before.checkout, None));
    assert!(it.logs().await.contains(&message.to_string()));
}

/// As when a filter of the repository (Git LFS) fails for one file.
#[tokio::test]
async fn a_merge_that_dies_half_way_says_whose_changes_it_left() {
    let it = Fixture::conflicted().await;
    it.push_to_main(&[(".gitattributes", "*.bin filter=needed\n"), ("a.bin", "theirs\n"), ("README.md", "# Main\n")]);
    it.repo.append_config("[filter \"needed\"]\n\tsmudge = false\n\tclean = cat\n\trequired = true\n");

    let (status, body) = it.post("start-merge").await;

    assert_eq!((status, body["code"].as_str()), (StatusCode::CONFLICT, Some("HALF_MERGED")), "{body}");
    let message = body["message"].as_str().unwrap();
    let whose = "The merge stopped half way and left changes in your checkout. They come from main, not from you: the checkout was clean just before. You can discard them, then click Resolve in VS Code again. Reason: Could not start the merge: ";
    assert!(message.starts_with(whose) && message.contains("a.bin"), "{message}");
    let left = checkout_git::dirty_files(it.repo.path()).await.unwrap();
    assert!(left.contains(&"README.md".to_string()), "{left:?}");
    let named: Vec<&str> =
        body["details"].as_array().unwrap().iter().filter_map(|d| d["message"].as_str()).collect();
    assert_eq!(named, left);
    let card = it.card().await;
    assert_eq!(card.status, TaskStatus::MergeConflicts);
    assert_eq!(card.error, Some(format!("{message} Files: {}.", left.join(", "))));
    // The server discards nothing.
    assert_eq!((it.merge_head(), it.read("README.md")), (None, "# Main\n".to_string()));

    // The next click finds them, and the card still says where they come from.
    let (status, body) = it.post("start-merge").await;
    assert_eq!((status, body["code"].as_str()), (StatusCode::CONFLICT, Some("DIRTY_TREE")), "{body}");
    assert!(it.card().await.error.unwrap().starts_with(whose));
}

/// Git's paths are from the top of the checkout, wherever the repository was
/// registered.
#[tokio::test]
async fn a_repository_registered_by_a_folder_inside_is_merged_from_the_top() {
    let it = Fixture::conflicted().await;
    std::fs::create_dir_all(it.repo.path().join("pkg")).unwrap();
    let url = format!("file://{}", it.repo.path().join("pkg").display());
    it.sql("UPDATE repositories SET url = ?2 WHERE id = ?1", &["repo-1", &url]).await;
    it.repo.write(".git/info/exclude", "theirs.txt\n");
    it.repo.write("theirs.txt", "my secrets\n");

    let message = "Git ignores these files of yours, and the merge would replace them with the ones in main. Move or rename them, then click Resolve in VS Code again.";
    it.assert_given_back("start-merge", Some("IGNORED_FILES"), message, &["theirs.txt"]).await;
    assert_eq!(it.read("theirs.txt"), "my secrets\n");
    std::fs::remove_file(it.repo.path().join("theirs.txt")).unwrap();

    let (status, body) = it.post("start-merge").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["path"], it.repo.path().display().to_string());
    assert_eq!(times_opened(it.repo.path()), 1);
    it.repo.write(FILE, "done\ntheirs\n");
    let (status, body) = it.post("resolve-conflicts").await;
    assert_eq!((status, body["status"].as_str()), (StatusCode::OK, Some("approved")), "{body}");
    it.assert_pr_created_from(&head(&it.repo)).await;
}

#[tokio::test]
async fn only_a_pr_card_with_conflicts_resolves_them() {
    let it = Fixture::reviewing().await;
    it.sql(
        "INSERT INTO tasks (id, title, description, repo_url, repository_id, status) VALUES (?1, 't', 'd', 'u', 'repo-1', 'draft')",
        &["standard-1"],
    )
    .await;

    for action in ["start-merge", "resolve-conflicts", "back-to-review"] {
        let message = "The PR card has no conflicts to resolve now (status: awaiting_review). Reload the page to see where it is.";
        it.assert_refused(action, None, message, &[]).await;

        let (status, body) = post_task(&it.state, &it.t1.id, action, None).await;
        assert_eq!(status, StatusCode::CONFLICT, "{action}: {body}");
        let message = "A spec's tasks have no conflicts of their own. They are resolved on the spec's PR card.";
        assert_eq!(body["message"], message, "{action}");

        let (status, body) = post_task(&it.state, "standard-1", action, None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{action}: {body}");
        let text = body["message"].as_str().unwrap();
        // Standard tasks keep their own resolve-conflicts.
        let expected = if action == "resolve-conflicts" {
            "Cannot resolve conflicts for task with status: draft. Expected: merge_conflicts"
        } else {
            "Only the PR card of a spec can do this."
        };
        assert!(text.contains(expected), "{action}: {text}");

        let (status, _) = post_task(&it.state, "no-such-task", action, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{action}");
    }
}

// -------------------------------------------------------- resolve-conflicts

#[tokio::test]
async fn conflicts_resolved_commits_the_merge_and_creates_the_pr() {
    let it = Fixture::merging().await;
    // Resolved and saved, not staged.
    it.repo.write(FILE, "done\ntheirs\n");
    let from = it.statuses().await.len();

    let (status, body) = it.post("resolve-conflicts").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    let url = format!("https://example.invalid/main...{}", it.branch);
    assert_eq!(body, json!({ "status": "approved", "pr_url": url }));
    let sha = head(&it.repo);
    it.assert_pr_created_from(&sha).await;
    assert_eq!(it.merge_head(), None);
    assert_eq!(it.repo.git(&["show", "-s", "--format=%s", &sha]), format!("Merge main into {}", it.branch));
    assert_eq!(it.read(FILE), "done\ntheirs\n");
    assert_eq!(it.statuses().await[from..], ["approved", "pr_created"]);
    let logs = it.logs().await;
    let merged = format!("Conflicts resolved: the merge is committed on the spec branch ({}).", &sha[..7]);
    assert!(logs.contains(&merged), "{logs:?}");
}

#[tokio::test]
async fn conflicts_resolved_takes_the_merge_the_user_committed() {
    let it = Fixture::merging().await;
    it.repo.write(FILE, "done\ntheirs\n");
    let sha = it.repo.commit("My merge");
    // Not part of that merge: it would be missing from the PR.
    it.repo.write("notes.txt", "mine\n");
    it.assert_refused(
        "resolve-conflicts",
        Some("DIRTY_TREE"),
        "The merge is committed, but the checkout has other uncommitted changes. Commit the ones that belong to the PR and stash the rest, then click Conflicts resolved again.",
        &["notes.txt"],
    )
    .await;
    std::fs::remove_file(it.repo.path().join("notes.txt")).unwrap();

    let (status, body) = it.post("resolve-conflicts").await;

    assert_eq!((status, body["status"].as_str()), (StatusCode::OK, Some("approved")), "{body}");
    assert_eq!(body.get("warnings"), None);
    it.assert_pr_created_from(&sha).await;
    assert!(it.logs().await.contains(&recorded_commits(&sha)));
}

/// It is the user's commit: only they know whether the markers belong there.
#[tokio::test]
async fn conflicts_resolved_warns_about_the_markers_the_user_committed() {
    let warning = format!(
        "These files had conflicts, and you committed them with conflict markers: {FILE}. If you did not mean to, fix them in another commit, and push it if the PR is already created."
    );
    let it = Fixture::merging().await;
    let sha = it.repo.commit("My merge");

    let (status, body) = it.post("resolve-conflicts").await;

    assert_eq!((status, body["status"].as_str()), (StatusCode::OK, Some("approved")), "{body}");
    assert_eq!(body["warnings"], json!([warning]));
    assert!(it.logs().await.contains(&warning));
    assert_eq!(it.pushed(), Some(sha));

    // A PR that fails says it as well.
    let it = Fixture::merging().await;
    let sha = it.repo.commit("My merge");
    it.repo.hook("pre-push", "echo 'not today' >&2\nexit 1\n");
    let (status, body) = it.post("resolve-conflicts").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let expected = format!(
        "Your commits up to {} are recorded, but the PR was not created. {warning} Click Create PR to try again. Reason: Push failed: not today",
        &sha[..7]
    );
    assert!(body["message"].as_str().unwrap().starts_with(&expected), "{body}");
}

#[tokio::test]
async fn conflicts_resolved_says_what_it_recorded_when_nothing_was_merged() {
    let it = Fixture::conflicted().await;
    it.repo.write("more.txt", "more\n");
    let sha = it.repo.commit("Not a merge");

    let (status, body) = it.post("resolve-conflicts").await;

    let what = format!(
        "Your commits up to {} are recorded, but the spec branch still conflicts with main in 1 file.",
        &sha[..7]
    );
    let message = format!("{what} Click Resolve in VS Code to merge main and fix the conflicts.");
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "status": "merge_conflicts", "conflict_files": [FILE], "message": message }));
    let card = it.card().await;
    assert_eq!((card.commit_sha.as_deref(), card.error), (Some(sha.as_str()), Some(format!("{what} Nothing was pushed."))));
    let logs = it.logs().await;
    assert!(logs.contains(&recorded_commits(&sha)), "{logs:?}");
    assert!(!logs.iter().any(|log| log.contains("merge is committed")), "{logs:?}");
}

/// `commit -a` stages it, although `git status` says nothing.
#[tokio::test]
async fn conflicts_resolved_never_takes_a_submodule_change_nobody_staged() {
    let sub = TestRepo::new();
    let it = Fixture::reviewing().await;
    it.repo.git(&["-c", "protocol.file.allow=always", "submodule", "add", "-q", &sub.url(), "sub"]);
    it.repo.append_config("[submodule \"sub\"]\n\tignore = all\n");
    it.record_tip(&server_commit(&it.repo, &it.tip, "Review changes: sub").await).await;
    assert_eq!(it.post("approve").await.1["status"], "merge_conflicts");
    assert_eq!(it.post("start-merge").await.0, StatusCode::OK);
    it.repo.write(FILE, "done\ntheirs\n");
    let mine = ["-C", "sub", "-c", "user.name=u", "-c", "user.email=u@e", "commit", "-q", "--allow-empty", "-m", "Mine"];
    it.repo.git(&mine);

    let unstaged = "Some changes are not staged, so they may not be part of the merge. Stage the ones that belong to it and move the rest out of the checkout, then click Conflicts resolved again.";
    it.assert_refused("resolve-conflicts", Some("UNSTAGED_FILES"), unstaged, &["sub"]).await;
}

#[tokio::test]
async fn conflicts_resolved_is_refused_while_something_is_left() {
    let it = Fixture::merging().await;
    let unresolved = "Some files still have conflicts. Remove the conflict markers, and stage the files that got none (deleted on one side, binary), then click Conflicts resolved again. If a file must keep lines that look like markers, commit the merge in VS Code first.";
    it.assert_refused("resolve-conflicts", Some("CONFLICTS_LEFT"), unresolved, &[FILE]).await;

    it.repo.write(FILE, "done\ntheirs\n");
    it.repo.write("theirs.txt", "edited without staging\n");
    it.repo.write("scratch.txt", "mine\n");
    let unstaged = "Some changes are not staged, so they may not be part of the merge. Stage the ones that belong to it and move the rest out of the checkout, then click Conflicts resolved again.";
    it.assert_refused("resolve-conflicts", Some("UNSTAGED_FILES"), unstaged, &["scratch.txt", "theirs.txt"]).await;

    assert_eq!(it.merge_head().as_deref(), Some(it.theirs.as_str()));
}

/// The files of the merge in progress count, not the ones on the card.
#[tokio::test]
async fn conflicts_resolved_looks_at_the_files_of_the_merge_in_progress() {
    let it = Fixture::merging().await;
    it.sql("UPDATE tasks SET conflict_files = '[]' WHERE id = ?1", &[&it.card_id]).await;
    // Staged with its markers: only the list of files tells.
    it.repo.git(&["add", FILE]);

    let (status, body) = it.post("resolve-conflicts").await;

    assert_eq!((status, body["code"].as_str()), (StatusCode::CONFLICT, Some("CONFLICTS_LEFT")), "{body}");
    assert_eq!(body["details"][0]["message"], FILE);
}

#[tokio::test]
async fn conflicts_resolved_needs_a_merge() {
    let it = Fixture::conflicted().await;
    let nothing = "There is no merge to finish: main is not merged into the spec branch yet. Click Resolve in VS Code to start it.";
    it.assert_refused("resolve-conflicts", None, nothing, &[]).await;

    // What `git merge --quit` leaves: staged files, and no merge.
    it.repo.write("theirs.txt", "only on main\n");
    it.repo.git(&["add", "theirs.txt"]);
    let no_merge = "The checkout has uncommitted changes, but no merge in progress. If they are your resolution, commit them in VS Code, then click Conflicts resolved again. If not, stash them, then click Resolve in VS Code to start the merge.";
    it.assert_refused("resolve-conflicts", None, no_merge, &[]).await;
}

#[tokio::test]
async fn a_merge_on_top_of_other_commits_is_the_users_to_commit() {
    let it = Fixture::conflicted().await;
    it.repo.write("more.txt", "more\n");
    it.repo.commit("The user's");
    checkout_merge::start_merge(it.repo.path(), &it.theirs).await.unwrap();

    let message = "The merge in progress is on top of commits made after the card's last one. Commit it in VS Code, then click Conflicts resolved again.";
    it.assert_refused("resolve-conflicts", Some("HEAD_MOVED"), message, &[]).await;

    it.repo.write(FILE, "done\ntheirs\n");
    let sha = it.repo.commit("My merge");
    let (status, body) = it.post("resolve-conflicts").await;
    assert_eq!((status, body["status"].as_str()), (StatusCode::OK, Some("approved")), "{body}");
    assert_eq!((it.card().await.commit_sha, it.pushed()), (Some(sha.clone()), Some(sha)));
}

#[tokio::test]
async fn a_merge_that_cannot_be_committed_returns_to_its_conflicts() {
    let it = Fixture::merging().await;
    it.repo.write(FILE, "done\ntheirs\n");
    it.repo.hook("pre-commit", "echo 'hook says no' >&2\nexit 1\n");
    let from = it.statuses().await.len();

    let (status, body) = it.post("resolve-conflicts").await;

    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let message = body["message"].as_str().unwrap();
    assert_eq!(
        message,
        "The merge could not be committed. It is still in progress in your checkout, with your changes. Fix the problem, then click Conflicts resolved again. Reason: Commit failed: hook says no"
    );
    let card = it.card().await;
    assert_eq!((card.status.clone(), card.error.as_deref()), (TaskStatus::MergeConflicts, Some(message)));
    assert_eq!(Fixture::files_of(&card), [FILE]);
    assert_eq!(it.statuses().await[from..], ["approved", "merge_conflicts"]);
    assert_eq!(it.errors().await, Vec::<String>::new());
    assert_eq!((it.merge_head().as_deref(), head(&it.repo)), (Some(it.theirs.as_str()), it.tip.clone()));
    assert_eq!((it.read(FILE), it.pushed()), ("done\ntheirs\n".to_string(), None));

    // Nothing was lost: once the hook passes, it goes on from there.
    it.repo.hook("pre-commit", "exit 0\n");
    let (status, body) = it.post("resolve-conflicts").await;
    assert_eq!((status, body["status"].as_str()), (StatusCode::OK, Some("approved")), "{body}");
    it.assert_pr_created_from(&head(&it.repo)).await;
}

#[tokio::test]
async fn a_resolved_merge_can_conflict_again_with_a_newer_base() {
    let it = Fixture::merging().await;
    it.repo.write(FILE, "done\ntheirs\n");
    let latest = it.push_to_main(&[(FILE, "theirs, again\n")]);

    let (status, body) = it.post("resolve-conflicts").await;

    let sha = head(&it.repo);
    let what = format!("Your merge is committed ({}), but the spec branch still conflicts with main in 1 file.", &sha[..7]);
    let message = format!("{what} Click Resolve in VS Code to merge main and fix the conflicts.");
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "status": "merge_conflicts", "conflict_files": [FILE], "message": message }));
    let card = it.card().await;
    assert_eq!(card.status, TaskStatus::MergeConflicts);
    assert_eq!(card.error, Some(format!("{what} Nothing was pushed.")));
    // The first merge counts: the next one starts after it.
    assert_eq!(card.commit_sha.as_deref(), Some(sha.as_str()));
    assert_eq!(card.base_commit.as_deref(), Some(it.theirs.as_str()));
    assert_eq!(it.pushed(), None);

    let (status, body) = it.post("start-merge").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(it.merge_head(), Some(latest.clone()));
    it.repo.write(FILE, "done\ntheirs, again\n");
    let (status, body) = it.post("resolve-conflicts").await;
    assert_eq!((status, body["status"].as_str()), (StatusCode::OK, Some("approved")), "{body}");
    assert_eq!(load_spec(&it.state, &it.spec_id).await.base_commit, Some(latest));
}

#[tokio::test]
async fn a_pr_that_fails_after_the_merge_returns_to_review_with_the_merge() {
    let it = Fixture::merging().await;
    it.repo.write(FILE, "done\ntheirs\n");
    it.repo.hook("pre-push", "echo 'not today' >&2\nexit 1\n");

    let (status, body) = it.post("resolve-conflicts").await;

    let sha = head(&it.repo);
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let message = body["message"].as_str().unwrap();
    let expected = format!(
        "Your merge is committed ({}), but the PR was not created. Click Create PR to try again. Reason: Push failed: not today",
        &sha[..7]
    );
    assert!(message.starts_with(&expected), "{message}");
    let card = it.card().await;
    assert_eq!((card.status, card.error.as_deref()), (TaskStatus::AwaitingReview, Some(message)));
    assert_eq!((card.commit_sha.as_deref(), card.conflict_files), (Some(sha.as_str()), None));
    assert_eq!(it.statuses().await.last().map(String::as_str), Some("awaiting_review"));
    // An open page takes an `error` event for a failed task, and stops listening.
    assert_eq!(it.errors().await, Vec::<String>::new());
    assert!(it.logs().await.contains(&message.to_string()));

    it.repo.hook("pre-push", "exit 0\n");
    let (status, body) = it.post("approve").await;
    assert_eq!((status, body["status"].as_str()), (StatusCode::OK, Some("approved")), "{body}");
    it.assert_pr_created_from(&sha).await;
}

/// A page reload while the merge is being committed.
#[tokio::test]
async fn a_dropped_conflicts_resolved_still_commits_and_creates_the_pr() {
    let it = Fixture::merging().await;
    it.repo.write(FILE, "done\ntheirs\n");
    it.repo.hook("pre-commit", &it.held_script());

    tokio::select! {
        answer = it.post("resolve-conflicts") => panic!("the commit was not held: {answer:?}"),
        _ = it.held() => {}
    }
    assert_eq!(it.card().await.status, TaskStatus::Approved);
    // Meanwhile nothing else can take the card.
    for action in ["start-merge", "resolve-conflicts", "back-to-review", "approve"] {
        let (status, body) = it.post(action).await;
        assert_refusal(action, status, &body, None, BUSY, &[]);
    }
    it.let_go();

    wait_until("the card to settle", || async { it.card().await.status != TaskStatus::Approved }).await;
    it.assert_pr_created_from(&head(&it.repo)).await;
}

/// The server stopped right after committing the merge, before recording it.
#[tokio::test]
async fn a_merge_cut_by_a_restart_goes_on_from_its_commit() {
    let it = Fixture::merging().await;
    it.repo.write(FILE, "done\ntheirs\n");
    let card_id = it.card_id.clone();
    it.state
        .db
        .call(move |conn| spec_chain_service::begin_conflict_resolution(conn, &card_id))
        .await
        .unwrap();
    let staged = [FILE.to_string()];
    let sha = checkout_merge::commit_merge(it.repo.path(), &it.branch, &it.tip, &it.theirs, &staged, "Merge")
        .await
        .unwrap();

    reset_interrupted_runs(&it.state.db).await;

    let card = it.card().await;
    assert_eq!(card.status, TaskStatus::MergeConflicts);
    assert_eq!(card.error.as_deref(), Some(spec_chain_service::MERGE_RESTART_NOTE));
    let (status, body) = it.post("resolve-conflicts").await;
    assert_eq!((status, body["status"].as_str()), (StatusCode::OK, Some("approved")), "{body}");
    it.assert_pr_created_from(&sha).await;
}

// ----------------------------------------------------------- back-to-review

#[tokio::test]
async fn back_to_review_leaves_the_conflicts_for_later() {
    let it = Fixture::conflicted().await;
    let before = it.everything().await;

    let (status, body) = it.post("back-to-review").await;

    assert_eq!((status, &body), (StatusCode::OK, &json!({ "status": "awaiting_review" })));
    let card = it.card().await;
    assert_eq!((card.status, card.error, card.conflict_files), (TaskStatus::AwaitingReview, None, None));
    assert_eq!(card.commit_sha, None);
    let after = it.everything().await;
    assert_eq!((after.checkout, after.merge_head, after.pushed), (before.checkout, before.merge_head, before.pushed));
    assert_eq!(it.statuses().await.last().map(String::as_str), Some("awaiting_review"));

    // Create PR looks again, and the chat takes a change request.
    let (status, body) = it.post("approve").await;
    assert_eq!((status, body["status"].as_str()), (StatusCode::OK, Some("merge_conflicts")), "{body}");
    assert_eq!(it.post("back-to-review").await.0, StatusCode::OK);
    let request = Some(json!({ "message": "Use the same name as main" }));
    let (status, body) = post_task(&it.state, &it.card_id, "feedback", request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(it.card().await.status, TaskStatus::Coding);
}

#[tokio::test]
async fn back_to_review_waits_for_the_merge_in_progress() {
    let it = Fixture::merging().await;

    let message = "A merge is in progress in your checkout. Finish it and click Conflicts resolved. To give it up and lose what you resolved, run `git merge --abort` in the checkout, then click Back to review again.";
    it.assert_refused("back-to-review", Some("MERGE_IN_PROGRESS"), message, &[]).await;

    // The user finished it on another branch.
    it.repo.write(FILE, "done\ntheirs\n");
    it.repo.git(&["branch", "mine"]);
    it.repo.git(&["symbolic-ref", "HEAD", "refs/heads/mine"]);
    it.repo.commit("My merge, elsewhere");
    let (status, body) = it.post("back-to-review").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(it.card().await.commit_sha, None, "the spec branch did not move");
}

/// Without the commit on the card, every later action would be refused: the
/// spec branch would never be at the card's last commit again.
#[tokio::test]
async fn back_to_review_keeps_the_merge_the_user_committed() {
    let it = Fixture::merging().await;
    it.repo.write(FILE, "done\ntheirs\n");
    let sha = it.repo.commit("My merge");

    let (status, body) = it.post("back-to-review").await;

    assert_eq!((status, &body), (StatusCode::OK, &json!({ "status": "awaiting_review" })));
    let card = it.card().await;
    assert_eq!((card.status, card.conflict_files), (TaskStatus::AwaitingReview, None));
    assert_eq!(card.commit_sha.as_deref(), Some(sha.as_str()));
    assert!(it.logs().await.contains(&recorded_commits(&sha)));
    let (status, body) = it.post("approve").await;
    assert_eq!((status, body["status"].as_str()), (StatusCode::OK, Some("approved")), "{body}");
    it.assert_pr_created_from(&sha).await;
}

#[tokio::test]
async fn back_to_review_needs_no_checkout() {
    let it = Fixture::conflicted().await;
    it.run_another_chain().await;
    it.lose_the_checkout().await;

    let (status, body) = it.post("back-to-review").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(it.card().await.status, TaskStatus::AwaitingReview);
}

// -------------------------------------------------------------- open-editor

#[tokio::test]
async fn open_editor_opens_the_checkout_for_a_spec_card() {
    let it = Fixture::reviewing().await;
    // Only a window: also while another spec runs, and with changes.
    it.run_another_chain().await;
    it.repo.write("notes.txt", "mine\n");
    let path = it.repo.path().display().to_string();

    for (opened, id) in [&it.t1.id, &it.card_id].into_iter().enumerate() {
        let (status, body) = post_task(&it.state, id, "open-editor", None).await;
        assert_eq!((status, &body), (StatusCode::OK, &json!({ "opened": true, "path": path })));
        assert_eq!(times_opened(it.repo.path()), opened + 1);
    }

    it.sql("UPDATE tasks SET status = 'draft' WHERE id = ?1", &[&it.t1.id]).await;
    let (status, body) = post_task(&it.state, &it.t1.id, "open-editor", None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["message"], "This task has not started yet, so it has no code to open.");

    vscode_is_missing_for(it.repo.path());
    let (status, body) = it.post("open-editor").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let missing = format!(
        "VS Code's `code` command was not found in PATH. Add it to PATH and restart agent-board, or open this folder yourself: {path}"
    );
    assert_eq!(body["message"], missing);

    it.lose_the_checkout().await;
    let (status, body) = it.post("open-editor").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let message = "The repository has no local checkout, so there is no folder to open.";
    assert_eq!(body["message"], message);
    assert_eq!(times_opened(it.repo.path()), 2);
}

#[tokio::test]
async fn open_editor_opens_the_worktree_of_a_standard_task_in_any_status() {
    let it = Fixture::reviewing().await;
    let id = uuid::Uuid::new_v4().to_string();
    it.sql(
        "INSERT INTO tasks (id, title, description, repo_url, repository_id, status) VALUES (?1, 't', 'd', 'u', 'repo-1', 'draft')",
        &[&id],
    )
    .await;

    let (status, body) = post_task(&it.state, &id, "open-editor", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let message = "This task has no worktree to open: it has not started yet, or its worktree was removed.";
    assert_eq!(body["message"], message);

    let worktree = it.state.config.worktrees_dir.join(format!("task-{id}"));
    std::fs::create_dir_all(&worktree).unwrap();
    for (opened, status) in ["coding", "awaiting_review", "merge_conflicts", "pr_created", "done"].into_iter().enumerate() {
        it.sql("UPDATE tasks SET status = ?2 WHERE id = ?1", &[&id, status]).await;
        let (code, body) = post_task(&it.state, &id, "open-editor", None).await;
        assert_eq!(code, StatusCode::OK, "{status}: {body}");
        assert_eq!(body, json!({ "opened": true, "path": worktree.display().to_string() }));
        assert_eq!(times_opened(&worktree), opened + 1);
    }
    assert_eq!(times_opened(it.repo.path()), 0);
    std::fs::remove_dir_all(&worktree).unwrap();
}

// ---------------------------------------------------------------------- MCP

#[tokio::test]
async fn the_mcp_tools_follow_the_same_rules_with_conflicts() {
    let it = Fixture::reviewing().await;
    let args = json!({ "task_id": it.card_id, "title": "Renamed", "message": "Rename it", "feedback": "Rename it" });

    let result = crate::mcp::tools::call_tool(&it.state, "approve_changes", args.clone()).await;

    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    let body: serde_json::Value = serde_json::from_str(text).unwrap_or_else(|e| panic!("{e}: {text}"));
    assert_eq!((&body["status"], &body["conflict_files"]), (&json!("merge_conflicts"), &json!([FILE])));
    assert!(body["message"].as_str().unwrap().contains("Resolve in VS Code"), "{body}");
    assert_eq!(it.card().await.status, TaskStatus::MergeConflicts);

    let before = it.everything().await;
    let resolve_first = "The PR has conflicts with its base branch. Resolve them on the PR card, or click Back to review there first.";
    for (tool, expected) in [
        ("approve_changes", resolve_first),
        ("send_feedback", resolve_first),
        ("request_changes", "Send the change request in the chat"),
        ("execute_task", CHAIN_OWNED),
        ("start_task", CHAIN_OWNED),
        ("update_task", "Spec tasks are managed by their spec."),
        ("delete_task", "Spec tasks are removed with their spec."),
        ("cancel_task", "No agent is running for this task."),
        ("mark_pr_merged", "merge_conflicts"),
        ("mark_pr_closed", "merge_conflicts"),
    ] {
        let result = crate::mcp::tools::call_tool(&it.state, tool, args.clone()).await;
        assert_eq!(result["isError"], true, "{tool}: {result}");
        let text = result["content"][0]["text"].as_str().unwrap_or_default();
        assert!(text.contains(expected), "{tool}: {text}");
    }
    assert_eq!(it.everything().await, before);
}
