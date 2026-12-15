//! Retry of a chain whose spec branch has commits of the user's: it goes on
//! from them, and everything after it agrees on where the branch is.

use super::*;

fn recorded(sha: &str) -> String {
    format!("Recorded your commits up to {}.", &sha[..7])
}

async fn logs_of(state: &AppState, task_id: &str) -> Vec<String> {
    logs(&state.sse_emitter.get_history(task_id).await)
}

/// The user commits `path` on the branch the checkout is on.
fn user_commit(repo: &TestRepo, path: &str) -> String {
    repo.write(path, "the user's\n");
    repo.commit(&format!("My {path}"))
}

async fn resume(state: &AppState, id: &str, body: serde_json::Value) {
    let (status, body) = post_resume(state, id, body).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// The run of `task_id` fails, as its completion records it.
async fn run_fails(state: &AppState, task_id: &str) {
    let id = task_id.to_string();
    assert!(state.db.call(move |conn| spec_chain_service::record_task_failed(conn, &id, "boom")).await.unwrap());
    state.agent_service.untrack_for_test(task_id).await;
    run_finished(state, task_id).await;
}

#[tokio::test]
async fn retry_runs_the_task_from_the_users_commits() {
    let repo = TestRepo::new();
    let state = chain_state(&repo).await;
    let (id, tasks, _) = failed_at_t002(&state, &repo, 3).await;
    user_commit(&repo, "a.txt");
    let mine = user_commit(&repo, "b.txt");

    resume(&state, &id, json!({ "note": "Go on" })).await;

    let t2 = load_task(&state, &tasks[1].id).await;
    assert_eq!((t2.status, t2.run_note.as_deref()), (TaskStatus::Coding, Some("Go on")));
    assert_eq!(t2.base_commit.as_deref(), Some(mine.as_str()), "its changes start after the user's");
    assert!(logs_of(&state, &t2.id).await.contains(&recorded(&mine)));
    assert_eq!(captured(&state).last().unwrap().entity_id, t2.id);

    // Another retry goes on from them again, and does not say it twice.
    run_fails(&state, &t2.id).await;
    resume(&state, &id, json!({})).await;
    assert_eq!(load_task(&state, &t2.id).await.base_commit.as_deref(), Some(mine.as_str()));
    let said = logs_of(&state, &t2.id).await.into_iter().filter(|line| *line == recorded(&mine)).count();
    assert_eq!(said, 1);

    // The chain moves on from the task's own commit.
    let sha2 = commit_task(&state, &repo, &tasks[1]).await;
    run_finished(&state, &tasks[1].id).await;
    let t3 = load_task(&state, &tasks[2].id).await;
    assert_eq!((t3.status, t3.base_commit.as_deref()), (TaskStatus::Coding, Some(sha2.as_str())));
}

#[tokio::test]
async fn retry_keeping_changes_takes_the_users_commits_too() {
    let repo = TestRepo::new();
    let state = chain_state(&repo).await;
    let (id, tasks, _) = failed_at_t002(&state, &repo, 2).await;
    let mine = user_commit(&repo, "mine.txt");
    repo.write("src/t2.rs", "half done\n");
    let before = snapshot(&state, &repo, &id).await;

    // Uncommitted changes are still refused unless they are kept.
    let (status, body) = post_resume(&state, &id, json!({})).await;
    assert_eq!((status, body["code"].as_str()), (StatusCode::CONFLICT, Some("DIRTY_TREE")), "{body}");
    assert_eq!(snapshot(&state, &repo, &id).await, before);

    resume(&state, &id, json!({ "keep_changes": true })).await;
    let t2 = load_task(&state, &tasks[1].id).await;
    assert_eq!((t2.status, t2.base_commit.as_deref()), (TaskStatus::Coding, Some(mine.as_str())));
}

/// Only the user's Retry takes their commits in.
#[tokio::test]
async fn a_commit_between_two_tasks_stops_the_chain_until_a_retry() {
    let repo = TestRepo::new();
    let state = chain_state(&repo).await;
    let (id, tasks, _) = sent_chain(&state, &repo, 2).await;
    routes::spec_chain::advance_chain(&state, &id).await;
    let sha1 = commit_task(&state, &repo, &tasks[0]).await;
    let mine = user_commit(&repo, "mine.txt");

    run_finished(&state, &tasks[0].id).await;

    let t2 = load_task(&state, &tasks[1].id).await;
    assert_eq!((t2.status, t2.base_commit.as_deref()), (TaskStatus::Failed, Some(sha1.as_str())));
    assert!(t2.error.unwrap().starts_with("The spec branch moved outside agent-board"));
    assert_eq!(captured(&state).len(), 1);

    resume(&state, &id, json!({})).await;
    let t2 = load_task(&state, &tasks[1].id).await;
    assert_eq!((t2.status, t2.base_commit.as_deref()), (TaskStatus::Coding, Some(mine.as_str())));
}

#[tokio::test]
async fn retry_of_a_branch_without_the_chains_last_commit_says_how_to_go_on() {
    // A task is next, or the verification.
    for verifying in [false, true] {
        let repo = TestRepo::new();
        let state = chain_state(&repo).await;
        let (id, sha1) = if verifying {
            done_but_stopped(&state, &repo).await
        } else {
            let (id, _, sha1) = failed_at_t002(&state, &repo, 2).await;
            (id, sha1)
        };
        // As after a rebase: the commit is replaced by another one.
        repo.git(&["commit", "-q", "--amend", "-m", "T001, reworded"]);
        user_commit(&repo, "mine.txt");
        let before = snapshot(&state, &repo, &id).await;

        for keep in [false, true] {
            let (status, body) = post_resume(&state, &id, json!({ "keep_changes": keep })).await;
            assert_eq!((status, body["code"].as_str()), (StatusCode::CONFLICT, Some("HEAD_MOVED")), "{body}");
            let message = format!(
                "The spec branch no longer has the chain's last commit ({0}). Put the branch back at {0}, then click Retry.",
                &sha1[..7]
            );
            assert_eq!(body["message"], message);
            assert_eq!(snapshot(&state, &repo, &id).await, before);
        }
    }
}

#[tokio::test]
async fn retry_with_a_merge_in_progress_is_refused_after_the_users_commits_too() {
    let repo = TestRepo::new();
    let state = chain_state(&repo).await;
    let (id, _, sha1) = failed_at_t002(&state, &repo, 2).await;
    let mine = user_commit(&repo, "mine.txt");
    repo.git(&["switch", "-q", "-c", "other", &sha1]);
    user_commit(&repo, "other.txt");
    repo.git(&["switch", "-q", "-"]);
    assert_eq!(head(&repo), mine);
    repo.git(&["merge", "-q", "--no-commit", "--no-ff", "other"]);
    let before = snapshot(&state, &repo, &id).await;

    // Nor with the changes kept: the run's commit would finish the merge.
    for keep in [false, true] {
        let (status, body) = post_resume(&state, &id, json!({ "keep_changes": keep })).await;

        assert_eq!((status, body["code"].as_str()), (StatusCode::CONFLICT, Some("MERGE_IN_PROGRESS")), "{body}");
        assert_eq!(snapshot(&state, &repo, &id).await, before);
    }
}

/// The run started from a commit of the user's, not from T001's: its commit is
/// still found.
#[tokio::test]
async fn a_commit_not_recorded_is_recovered_when_its_run_started_from_the_users() {
    let repo = TestRepo::new();
    let state = chain_state(&repo).await;
    let (id, tasks, _) = failed_at_t002(&state, &repo, 3).await;
    let mine = user_commit(&repo, "mine.txt");
    resume(&state, &id, json!({})).await;
    // The server stops right after the commit of T002.
    repo.write("src/t2.rs", "done\n");
    let sha2 = server_commit(&repo, &mine, "T002 · Task 2").await;
    state.agent_service.untrack_for_test(&tasks[1].id).await;
    reset_interrupted_runs(&state.db).await;

    resume(&state, &id, json!({})).await;

    let t2 = load_task(&state, &tasks[1].id).await;
    assert_eq!((t2.status, t2.commit_sha.as_deref()), (TaskStatus::Done, Some(sha2.as_str())));
    let changes = t2.changes_data.unwrap();
    assert!(changes.contains("src/t2.rs") && !changes.contains("mine.txt"), "{changes}");
    let t3 = load_task(&state, &tasks[2].id).await;
    assert_eq!((t3.status, t3.base_commit.as_deref()), (TaskStatus::Coding, Some(sha2.as_str())));
}

#[tokio::test]
async fn retry_at_the_verification_checks_the_users_commits_and_the_card_goes_on_from_them() {
    let repo = TestRepo::new();
    let state = chain_state(&repo).await;
    let (id, _) = done_but_stopped(&state, &repo).await;
    let mine = user_commit(&repo, "mine.txt");

    resume(&state, &id, json!({})).await;

    let card = chain_tasks(&state, &id).await.pop().unwrap();
    assert_eq!((card.kind, card.status, card.verification), (TaskKind::SpecPr, TaskStatus::Coding, None));
    assert_eq!(card.commit_sha.as_deref(), Some(mine.as_str()));
    let changes = card.changes_data.unwrap();
    assert!(changes.contains("src/t1.rs") && changes.contains("mine.txt"), "{changes}");
    assert!(logs_of(&state, &card.id).await.contains(&recorded(&mine)));
    let start = captured(&state).pop().unwrap();
    assert_eq!(start.entity_id, card.id);
    assert!(start.prompt.contains("You are the verification agent"));

    // The checks end; Create PR and a change request go on from there.
    checks_pass(&state, &card.id).await;

    let (status, body) = post_task(&state, &card.id, "approve", None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    // Past every check of the checkout: there is just no remote here.
    assert_eq!(body["message"], "Failed to create PR: The checkout has no origin remote to push the spec branch to.");
    let (status, body) = post_task(&state, &card.id, "feedback", Some(json!({ "message": "Rename it" }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(load_task(&state, &card.id).await.commit_sha.as_deref(), Some(mine.as_str()));
}

/// `main` gets a commit, with `theirs.txt`, and the user merges it into the spec
/// branch, which the checkout is on. Returns that commit.
fn merge_main(repo: &TestRepo) -> String {
    let branch = current_branch(repo);
    repo.git(&["switch", "-q", "main"]);
    let theirs = user_commit(repo, "theirs.txt");
    repo.git(&["update-ref", "refs/remotes/origin/main", &theirs]);
    repo.git(&["switch", "-q", &branch]);
    repo.git(&["merge", "-q", "--no-ff", "-m", "Merge main", "main"]);
    theirs
}

/// The PR card's checks pass, as its run's completion records it.
async fn checks_pass(state: &AppState, card_id: &str) {
    let id = card_id.to_string();
    let passed = json!({ "result": "done", "tests": "pass", "notes": "", "dirty_files": [] });
    let passed = serde_json::from_value(passed).unwrap();
    state.db.call(move |conn| spec_chain_service::record_verification(conn, &id, &passed, "{}")).await.unwrap();
    state.agent_service.untrack_for_test(card_id).await;
}

/// The files that the PR card shows once the user commits `mine.txt` and runs
/// its checks again.
async fn files_shown_after_a_commit(state: &AppState, repo: &TestRepo, card_id: &str) -> Vec<String> {
    checks_pass(state, card_id).await;
    user_commit(repo, "mine.txt");
    let (status, body) = post_task(state, card_id, "verify", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let changes = load_task(state, card_id).await.changes_data.unwrap();
    let changes: serde_json::Value = serde_json::from_str(&changes).unwrap();
    changes["files"].as_array().unwrap().iter().map(|file| file["path"].as_str().unwrap().to_string()).collect()
}

/// Otherwise the PR card would show what came with the base as the spec's.
#[tokio::test]
async fn the_cards_changes_start_at_the_base_the_user_merged() {
    // Merged before a task, or before the verification.
    for verifying in [false, true] {
        let repo = TestRepo::new();
        let state = chain_state(&repo).await;
        let (id, theirs) = if verifying {
            let (id, _) = done_but_stopped(&state, &repo).await;
            let theirs = merge_main(&repo);
            resume(&state, &id, json!({})).await;
            (id, theirs)
        } else {
            let (id, tasks, _) = failed_at_t002(&state, &repo, 2).await;
            let base = load_spec(&state, &id).await.base_commit;
            let theirs = merge_main(&repo);
            resume(&state, &id, json!({})).await;
            assert_eq!(load_task(&state, &tasks[1].id).await.base_commit, Some(head(&repo)));
            assert_eq!(load_spec(&state, &id).await.base_commit, base, "no commit of the chain has the merge yet");
            commit_task(&state, &repo, &tasks[1]).await;
            run_finished(&state, &tasks[1].id).await;
            (id, theirs)
        };

        let card = chain_tasks(&state, &id).await.pop().unwrap();
        assert_eq!((card.kind, card.base_commit.as_ref()), (TaskKind::SpecPr, Some(&theirs)));
        assert_eq!(load_spec(&state, &id).await.base_commit, Some(theirs));
        let files = files_shown_after_a_commit(&state, &repo, &card.id).await;
        assert!(files.contains(&"src/t1.rs".to_string()) && !files.contains(&"theirs.txt".to_string()), "{files:?}");
    }
}

/// The user merges `main`, retries, and takes the merge back when that fails too.
#[tokio::test]
async fn a_merge_undone_before_the_chain_commits_on_it_leaves_no_trace() {
    let repo = TestRepo::new();
    let state = chain_state(&repo).await;
    let (id, tasks, sha1) = failed_at_t002(&state, &repo, 2).await;
    let base = load_spec(&state, &id).await.base_commit;
    merge_main(&repo);
    resume(&state, &id, json!({})).await;
    run_fails(&state, &tasks[1].id).await;
    repo.git(&["reset", "-q", "--hard", &sha1]);

    resume(&state, &id, json!({})).await;
    commit_task(&state, &repo, &tasks[1]).await;
    run_finished(&state, &tasks[1].id).await;

    let card = chain_tasks(&state, &id).await.pop().unwrap();
    assert_eq!((card.kind, &card.base_commit), (TaskKind::SpecPr, &base));
    assert_eq!(load_spec(&state, &id).await.base_commit, base);
    let files = files_shown_after_a_commit(&state, &repo, &card.id).await;
    assert!(!files.contains(&"theirs.txt".to_string()), "shown as deleted by the spec: {files:?}");
}

#[tokio::test]
async fn retry_goes_on_after_a_merge_is_undone_with_no_task_done() {
    let repo = TestRepo::new();
    let state = chain_state(&repo).await;
    let (id, tasks, base) = sent_chain(&state, &repo, 2).await;
    routes::spec_chain::advance_chain(&state, &id).await;
    run_fails(&state, &tasks[0].id).await;
    merge_main(&repo);
    resume(&state, &id, json!({})).await;
    run_fails(&state, &tasks[0].id).await;
    repo.git(&["reset", "-q", "--hard", &base]);

    resume(&state, &id, json!({})).await;

    let t1 = load_task(&state, &tasks[0].id).await;
    assert_eq!((t1.status, t1.base_commit), (TaskStatus::Coding, Some(base)));
}
