//! GET /api/tasks/:id/changes for a standard task: what its runs stored, or
//! what its worktree holds now, diffed from the commit the task began at. The
//! worktree is a git worktree of the repository's checkout (a `TestRepo` under
//! the OS temp dir), where the server keeps it. The checkout is the user's:
//! its changes are never listed as the task's. Only git reads run, besides the
//! setup.

use std::collections::HashMap;
use std::path::PathBuf;

use super::*;

/// A standard task of `repo-1` in `status` that began at `base`, with no
/// stored changes.
async fn task_from(state: &AppState, base: &str, status: &str) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    let (task_id, base, status) = (id.clone(), base.to_string(), status.to_string());
    state
        .db
        .call(move |conn| {
            conn.execute(
                "INSERT INTO tasks (id, title, description, repo_url, target_branch, repository_id, status, base_commit) \
                 VALUES (?1, 'Add a page', 'Add it', '', 'main', 'repo-1', ?3, ?2)",
                [task_id.as_str(), base.as_str(), status.as_str()],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    id
}

/// Sets `column` of task `id` to `value`.
async fn set_task(state: &AppState, id: &str, column: &str, value: &str) {
    let sql = format!("UPDATE tasks SET {column} = ?2 WHERE id = ?1");
    let (id, value) = (id.to_string(), value.to_string());
    state
        .db
        .call(move |conn| {
            conn.execute(&sql, [id.as_str(), value.as_str()])?;
            Ok(())
        })
        .await
        .unwrap();
}

/// The changes an earlier run of the task stored: one file, `stored.txt`.
fn stored_changes() -> String {
    json!({ "files": [{ "path": "stored.txt", "status": "added" }], "diff": "+stored" }).to_string()
}

/// The task's worktree, where its runs work: a git worktree of the checkout
/// at `base`, at the path the server keeps it. Removed on drop.
struct Worktree<'a> {
    repo: &'a TestRepo,
    path: PathBuf,
}

impl<'a> Worktree<'a> {
    fn add(state: &AppState, repo: &'a TestRepo, id: &str, base: &str) -> Self {
        let path = state.config.worktrees_dir.join(format!("task-{id}"));
        let (branch, dir) = (format!("feature/task-{id}"), path.display().to_string());
        repo.git(&["worktree", "add", "-q", "-b", &branch, &dir, base]);
        Self { repo, path }
    }

    fn write(&self, rel: &str, text: &str) {
        let full = self.path.join(rel);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, text).unwrap();
    }

    /// Runs git in the worktree, through the checkout's guarded runner.
    fn git(&self, args: &[&str]) {
        let dir = self.path.display().to_string();
        let mut all = vec!["-C", dir.as_str()];
        all.extend_from_slice(args);
        self.repo.git(&all);
    }

    fn commit(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["-c", "user.name=Test User", "-c", "user.email=test@example.com", "commit", "-q", "-m", message]);
    }
}

impl Drop for Worktree<'_> {
    fn drop(&mut self) {
        if self.path.starts_with(std::env::temp_dir()) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

/// The route's answer for task `id`.
async fn changes(state: &AppState, id: &str) -> serde_json::Value {
    let (status, body) = call(state, Method::GET, &format!("/api/tasks/{id}/changes"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

/// The files the route lists for task `id`, by path.
async fn listed(state: &AppState, id: &str) -> HashMap<String, serde_json::Value> {
    let body = changes(state, id).await;
    body["files"]
        .as_array()
        .unwrap_or_else(|| panic!("no files: {body}"))
        .iter()
        .map(|file| (file["path"].as_str().unwrap().to_string(), file.clone()))
        .collect()
}

/// The status comes from git's two status columns, never from the path:
/// `README.md` has an `A` and `Dockerfile` a `D`. Most entries start with a
/// space, the first one too, which a trimmed output loses.
#[tokio::test]
async fn uncommitted_files_get_their_status_from_git_not_from_their_names() {
    let repo = TestRepo::new();
    let state = chain_state(&repo).await;
    repo.write("Dockerfile", "FROM rust\n");
    repo.write("gone.txt", "bye\n");
    let base = repo.commit("Add files");
    let id = task_from(&state, &base, "awaiting_review").await;
    let worktree = Worktree::add(&state, &repo, &id, &base);
    worktree.write("README.md", "# Test repo\nMore.\n");
    worktree.write("Dockerfile", "FROM rust:1\n");
    std::fs::remove_file(worktree.path.join("gone.txt")).unwrap();
    worktree.write("new.txt", "fresh\n");
    worktree.write("staged.txt", "staged\n");
    worktree.git(&["add", "staged.txt"]);

    let files = listed(&state, &id).await;

    let summary = |path: &str| {
        let file = &files[path];
        (file["status"].clone(), file["oldContent"].clone(), file["newContent"].clone())
    };
    assert_eq!(files.len(), 5, "{files:?}");
    assert_eq!(summary("README.md"), (json!("modified"), json!("# Test repo\n"), json!("# Test repo\nMore.\n")));
    assert_eq!(summary("Dockerfile"), (json!("modified"), json!("FROM rust\n"), json!("FROM rust:1\n")));
    assert_eq!(summary("gone.txt"), (json!("deleted"), json!("bye\n"), json!("")));
    assert_eq!(summary("new.txt"), (json!("added"), json!(""), json!("fresh\n")));
    assert_eq!(summary("staged.txt"), (json!("added"), json!(""), json!("staged\n")));
    assert_eq!((&files["README.md"]["additions"], &files["README.md"]["deletions"]), (&json!(1), &json!(0)));
}

/// With `core.autocrlf=true` (Git for Windows' default) git stores text files
/// with LF and checks them out with CRLF, so the file at the base and the file
/// on disk differ on every line. Both sides come with LF, as git compares
/// them: only the changed lines differ. The old side keeps its last newline
/// and its leading spaces.
#[tokio::test]
async fn crlf_files_on_disk_are_compared_with_what_git_stores_as_git_does() {
    let repo = TestRepo::new();
    let state = chain_state(&repo).await;
    repo.append_config("[core]\n\tautocrlf = true\n");
    repo.write("src/calc.js", "  function add(a, b) {\r\n  return a + b;\r\n}\r\n");
    let base = repo.commit("Add calc");
    let id = task_from(&state, &base, "awaiting_review").await;
    let worktree = Worktree::add(&state, &repo, &id, &base);
    worktree.write(
        "src/calc.js",
        "  function add(a, b) {\r\n  return b + a;\r\n}\r\n\r\nfunction sub(a, b) {\r\n  return a - b;\r\n}\r\n",
    );
    worktree.write("src/new.js", "one\r\ntwo\r\n");

    let files = listed(&state, &id).await;

    let calc = &files["src/calc.js"];
    assert_eq!(calc["status"], "modified");
    assert_eq!(calc["oldContent"], "  function add(a, b) {\n  return a + b;\n}\n");
    assert_eq!(
        calc["newContent"],
        "  function add(a, b) {\n  return b + a;\n}\n\nfunction sub(a, b) {\n  return a - b;\n}\n"
    );
    assert_eq!((&calc["additions"], &calc["deletions"]), (&json!(5), &json!(1)));
    assert_eq!(files["src/new.js"]["newContent"], "one\ntwo\n");
}

/// A canceled or failed run stores no changes: what the task did so far is
/// what its worktree holds now, committed or not, even when an earlier run of
/// the task stored older changes. A task in review still shows what its run
/// stored. The user's own edits in the checkout are never listed.
#[tokio::test]
async fn a_canceled_or_failed_task_lists_what_its_worktree_holds_now() {
    let repo = TestRepo::new();
    let state = chain_state(&repo).await;
    let base = head(&repo);
    let id = task_from(&state, &base, "canceled").await;
    set_task(&state, &id, "changes_data", &stored_changes()).await;
    let worktree = Worktree::add(&state, &repo, &id, &base);
    worktree.write("first.txt", "first\n");
    worktree.commit("First run");
    worktree.write("README.md", "# Test repo\nMore.\n");
    repo.write("README.md", "# Mine\n");
    repo.write("mine.txt", "mine\n");

    for status in ["canceled", "failed"] {
        set_task(&state, &id, "status", status).await;

        let files = listed(&state, &id).await;

        let summary = |path: &str| {
            let file = files.get(path).unwrap_or_else(|| panic!("{status}: {path} not listed: {files:?}"));
            (file["status"].clone(), file["oldContent"].clone(), file["newContent"].clone())
        };
        assert_eq!(files.len(), 2, "{status}: {files:?}");
        assert_eq!(summary("first.txt"), (json!("added"), json!(""), json!("first\n")));
        assert_eq!(summary("README.md"), (json!("modified"), json!("# Test repo\n"), json!("# Test repo\nMore.\n")));
    }

    set_task(&state, &id, "status", "awaiting_review").await;
    assert_eq!(listed(&state, &id).await.keys().collect::<Vec<_>>(), ["stored.txt"]);
}

/// A task without a worktree (removed, or never made) lists what its runs
/// stored, else nothing: the checkout's changes are the user's, not the task's.
#[tokio::test]
async fn a_task_without_a_worktree_never_lists_the_checkout() {
    let repo = TestRepo::new();
    let state = chain_state(&repo).await;
    let base = head(&repo);
    repo.write("README.md", "# Mine\n");
    repo.write("mine.txt", "mine\n");
    let id = task_from(&state, &base, "canceled").await;

    for status in ["canceled", "failed", "awaiting_review"] {
        set_task(&state, &id, "status", status).await;
        assert_eq!(changes(&state, &id).await, json!({ "files": [], "diff": "" }), "{status}");
    }

    set_task(&state, &id, "changes_data", &stored_changes()).await;
    for status in ["canceled", "failed", "awaiting_review"] {
        set_task(&state, &id, "status", status).await;
        assert_eq!(listed(&state, &id).await.keys().collect::<Vec<_>>(), ["stored.txt"], "{status}");
    }
}

/// What the MCP `get_changes` tool and the `changes` resource answer for task
/// `id`: the JSON they hold.
async fn mcp_changes(state: &AppState, id: &str) -> (serde_json::Value, serde_json::Value) {
    let tool = crate::mcp::tools::call_tool(state, "get_changes", json!({ "task_id": id })).await;
    assert_ne!(tool["isError"], true, "{tool}");
    let uri = format!("agentboard://tasks/{id}/changes");
    let resource = crate::mcp::resources::read_resource(state, &uri).await;
    let text = |value: &serde_json::Value| serde_json::from_str(value.as_str().unwrap()).unwrap();
    (text(&tool["content"][0]["text"]), text(&resource["contents"][0]["text"]))
}

/// MCP clients see what the dashboard shows: while the agent works, what the
/// task's worktree holds, not only what a finished run stored.
#[tokio::test]
async fn mcp_lists_what_the_worktree_of_a_running_task_holds() {
    let repo = TestRepo::new();
    let state = chain_state(&repo).await;
    let base = head(&repo);
    let id = task_from(&state, &base, "planning").await;
    let worktree = Worktree::add(&state, &repo, &id, &base);
    worktree.write("README.md", "# Test repo\nMore.\n");

    let (tool, resource) = mcp_changes(&state, &id).await;
    assert_eq!(tool, changes(&state, &id).await);
    assert_eq!(resource, tool);
    let paths: Vec<&str> = tool["files"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap()).collect();
    assert_eq!(paths, ["README.md"]);
}

/// With no worktree and nothing stored, both say there is nothing yet.
#[tokio::test]
async fn mcp_says_when_a_task_has_no_changes() {
    let repo = TestRepo::new();
    let state = chain_state(&repo).await;
    let id = task_from(&state, &head(&repo), "planning").await;

    let (tool, resource) = mcp_changes(&state, &id).await;
    assert_eq!(tool["error"], "no_changes_available", "{tool}");
    assert_eq!(resource["error"], "No changes available", "{resource}");
}
