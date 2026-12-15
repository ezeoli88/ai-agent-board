//! Merge locally on a standard task in review whose repository has no GitHub or
//! GitLab remote, through the router. The task's worktree is a real one, made
//! by `setup_worktree` from a `TestRepo`, and everything lives under the OS
//! temp dir.

use std::time::Duration;

use super::*;
use crate::services::checkout_git::test_support::{message_of, read, state as repo_state, status, tip};

/// A state whose repository `repo-1` is a `TestRepo` with no remote, and its
/// data dir, removed on drop.
struct Server {
    state: AppState,
    data_dir: PathBuf,
    repo: TestRepo,
}

impl Drop for Server {
    fn drop(&mut self) {
        // A git command started in the background may still work there for a moment.
        for _ in 0..50 {
            let _ = std::fs::remove_dir_all(&self.data_dir);
            if !self.data_dir.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

impl Server {
    async fn new() -> Self {
        let repo = TestRepo::new();
        // Short: git for Windows refuses paths of more than 260 characters.
        let data_dir = std::env::temp_dir().join(format!("ab-{}", &uuid::Uuid::new_v4().to_string()[..8]));
        let state = test_state(&data_dir);
        let url = format!("file://{}", repo.url());
        state
            .db
            .call(move |conn| {
                crate::db::migrations::run_migrations(conn)?;
                conn.execute("INSERT INTO repositories (id, name, url) VALUES ('repo-1', 'Repo', ?1)", [&url])?;
                Ok(())
            })
            .await
            .unwrap();
        state.agent_service.capture_starts_for_test();
        Self { state, data_dir, repo }
    }

    /// A standard task in review, with its worktree on `feature/task-<id>` and
    /// what `edit` writes there left uncommitted, as its agent leaves it.
    async fn reviewed_task(&self, edit: impl FnOnce(&Path)) -> (String, PathBuf) {
        let id = uuid::Uuid::new_v4().to_string();
        let task_id = id.clone();
        self.state
            .db
            .call(move |conn| {
                conn.execute(
                    "INSERT INTO tasks (id, title, description, repo_url, target_branch, repository_id, status) \
                     VALUES (?1, 'Add a page', 'Add it', '', 'main', 'repo-1', 'awaiting_review')",
                    [task_id.as_str()],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let url = format!("file://{}", self.repo.url());
        let worktree = self.state.git_service.setup_worktree(&id, &url, "main").await.unwrap().worktree_path;
        edit(&worktree);
        (id, worktree)
    }

    async fn merge(&self, id: &str) -> (StatusCode, serde_json::Value) {
        post_task(&self.state, id, "merge-local", None).await
    }

    async fn info(&self, id: &str) -> (StatusCode, serde_json::Value) {
        call(&self.state, Method::GET, &format!("/api/tasks/{id}/merge-local"), None).await
    }
}

fn adds_page(worktree: &Path) {
    std::fs::write(worktree.join("page.txt"), "page\n").unwrap();
}

fn same_folder(a: &Path, b: &Path) -> bool {
    std::fs::canonicalize(a).unwrap() == std::fs::canonicalize(b).unwrap()
}

#[tokio::test]
async fn merge_locally_merges_the_task_into_its_checked_out_branch_and_finishes_it() {
    let server = Server::new().await;
    let (id, worktree) = server.reviewed_task(adds_page).await;
    let mut changes = server.state.data_emitter.subscribe();

    let (code, body) = server.merge(&id).await;

    assert_eq!(code, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "done");
    assert_eq!(body["merge"], "fast_forward");
    assert_eq!(body["task_branch"], format!("feature/task-{id}"));
    assert_eq!(body["target_branch"], "main");
    assert_eq!(body["commit"], tip(&server.repo, "main"));
    assert!(same_folder(Path::new(body["repo_path"].as_str().unwrap()), server.repo.path()));
    // The change the agent left uncommitted is in the merge, as Create PR commits it.
    assert!(message_of(&server.repo, &tip(&server.repo, "main")).starts_with("feat: Add a page"));
    assert_eq!(read(&server.repo, "page.txt"), "page\n");
    assert_eq!(status(&server.repo), Vec::<String>::new());
    assert_eq!(read(&server.repo, ".git/HEAD"), "ref: refs/heads/main\n");
    assert_eq!(load_task(&server.state, &id).await.status, TaskStatus::Done);
    assert!(!worktree.exists(), "the worktree is removed, as a merged PR's");
    assert!(drain(&mut changes).contains(&("task".to_string(), "updated".to_string(), id.clone())));
}

#[tokio::test]
async fn merge_locally_refuses_a_checkout_with_uncommitted_changes_and_keeps_the_task_in_review() {
    let server = Server::new().await;
    let (id, worktree) = server.reviewed_task(adds_page).await;
    server.repo.write("README.md", "# Mine\n");
    let (before, main) = (repo_state(&server.repo), tip(&server.repo, "main"));

    let (code, body) = server.merge(&id).await;

    assert_eq!(code, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "DIRTY_TREE");
    assert_eq!(body["details"], json!([{ "field": "files", "message": "README.md" }]));
    let message = body["message"].as_str().unwrap();
    assert!(message.starts_with("main is checked out in "), "{message}");
    assert!(message.contains("Commit or stash them first"), "{message}");
    assert_eq!(repo_state(&server.repo), before);
    assert_eq!(read(&server.repo, "README.md"), "# Mine\n");
    assert_eq!(tip(&server.repo, "main"), main);
    let task = load_task(&server.state, &id).await;
    assert_eq!(task.status, TaskStatus::AwaitingReview);
    assert!(task.error.as_deref().is_some_and(|error| error.contains("Commit or stash them first")));
    assert!(worktree.join("page.txt").exists(), "the task's worktree stays");
}

#[tokio::test]
async fn merge_locally_is_offered_only_while_the_repository_has_no_github_or_gitlab_remote() {
    let server = Server::new().await;
    let (id, _) = server.reviewed_task(adds_page).await;

    let (code, body) = server.info(&id).await;

    assert_eq!(code, StatusCode::OK, "{body}");
    assert_eq!(body["available"], true, "{body}");
    assert_eq!(body["task_branch"], format!("feature/task-{id}"));
    assert_eq!(body["target_branch"], "main");
    assert!(same_folder(Path::new(body["repo_path"].as_str().unwrap()), server.repo.path()));

    server.repo.git(&["remote", "add", "origin", "https://github.com/acme/app.git"]);
    let (code, body) = server.info(&id).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert_eq!(body["available"], false, "{body}");
    assert!(body["reason"].as_str().unwrap().contains("Use Create PR"), "{body}");

    let main = tip(&server.repo, "main");
    let (code, body) = server.merge(&id).await;
    assert_eq!(code, StatusCode::CONFLICT, "{body}");
    assert_eq!(tip(&server.repo, "main"), main);
    assert_eq!(load_task(&server.state, &id).await.status, TaskStatus::AwaitingReview);
}
