//! GET /api/tasks/:id/changes for a standard task with no stored changes: the
//! route reads them from the repository's checkout, a `TestRepo` under the OS
//! temp dir, diffed from the commit the task began at. Only git reads run.

use std::collections::HashMap;

use super::*;

/// A standard task of `repo-1` that began at `base`, with no stored changes.
async fn task_from(state: &AppState, base: &str) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    let (task_id, base) = (id.clone(), base.to_string());
    state
        .db
        .call(move |conn| {
            conn.execute(
                "INSERT INTO tasks (id, title, description, repo_url, target_branch, repository_id, status, base_commit) \
                 VALUES (?1, 'Add a page', 'Add it', '', 'main', 'repo-1', 'awaiting_review', ?2)",
                [task_id.as_str(), base.as_str()],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    id
}

/// The files the route lists for task `id`, by path.
async fn listed(state: &AppState, id: &str) -> HashMap<String, serde_json::Value> {
    let (status, body) = call(state, Method::GET, &format!("/api/tasks/{id}/changes"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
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
    repo.write("README.md", "# Test repo\nMore.\n");
    repo.write("Dockerfile", "FROM rust:1\n");
    std::fs::remove_file(repo.path().join("gone.txt")).unwrap();
    repo.write("new.txt", "fresh\n");
    repo.write("staged.txt", "staged\n");
    repo.git(&["add", "staged.txt"]);
    let id = task_from(&state, &base).await;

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
    repo.write(
        "src/calc.js",
        "  function add(a, b) {\r\n  return b + a;\r\n}\r\n\r\nfunction sub(a, b) {\r\n  return a - b;\r\n}\r\n",
    );
    repo.write("src/new.js", "one\r\ntwo\r\n");
    let id = task_from(&state, &base).await;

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
