//! Cancel on a standard task, from the dashboard and through MCP, at any moment
//! of its agent's start; and the agents a standard task may run with. The starts
//! prepare a real worktree of a `TestRepo`, under the OS temp dir.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use super::*;
use crate::agent::AgentType;
use crate::error::AppError;
use crate::mcp::tools::call_tool;
use crate::routes::tasks::{launch_agent, mark_planning, record_start_failed, run_start};
use crate::services::agent_service::PendingStart;

/// The dashboard knows a cancellation by this text.
const CANCELED: &str = "Task canceled by user";

const MESSAGE: &str = "Use a table instead";

/// Why a message to an agent that can't take it is refused.
const CANT_TAKE_IT: &str = "The agent can't take messages while it works. Wait for it to finish, or cancel it and then send your message.";

/// A state whose agent starts are captured, and its data dir, removed on drop.
struct Server {
    state: AppState,
    data_dir: PathBuf,
    _repo: TestRepo,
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
        Self { state, data_dir, _repo: repo }
    }

    /// A standard task in `status`.
    async fn task(&self, status: TaskStatus) -> Task {
        let id = uuid::Uuid::new_v4().to_string();
        let task_id = id.clone();
        self.state
            .db
            .call(move |conn| {
                conn.execute(
                    "INSERT INTO tasks (id, title, description, repo_url, target_branch, repository_id, status) \
                     VALUES (?1, 'Add a page', 'Add it', '', 'main', 'repo-1', ?2)",
                    [task_id.as_str(), status.as_str()],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        load_task(&self.state, &id).await
    }

    /// Cancels the task from the dashboard, or through MCP.
    async fn cancel(&self, id: &str, mcp: bool) {
        let answer = if mcp {
            self.mcp("cancel_task", json!({ "task_id": id })).await.unwrap()
        } else {
            let (status, body) = post_task(&self.state, id, "cancel", None).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            body
        };
        assert_eq!(answer, json!({ "status": "canceled" }));
    }

    /// The tool's answer, or its error text.
    async fn mcp(&self, tool: &str, args: serde_json::Value) -> Result<serde_json::Value, String> {
        let result = call_tool(&self.state, tool, args).await;
        let text = result["content"][0]["text"].as_str().unwrap().to_string();
        if result["isError"] == true {
            return Err(text);
        }
        Ok(serde_json::from_str(&text).unwrap())
    }

    /// Sends the user's message from the dashboard, or through MCP. Returns the
    /// answer's status.
    async fn message(&self, id: &str, text: &str, mcp: bool) -> String {
        let answer = if mcp {
            self.mcp("send_feedback", json!({ "task_id": id, "message": text })).await.unwrap()
        } else {
            let (status, body) = post_task(&self.state, id, "feedback", Some(json!({ "message": text }))).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            body
        };
        answer["status"].as_str().unwrap().to_string()
    }

    /// Requests changes on the task, from the dashboard or through MCP.
    async fn request_changes(&self, id: &str, text: &str, mcp: bool) {
        if mcp {
            self.mcp("request_changes", json!({ "task_id": id, "feedback": text })).await.unwrap();
        } else {
            let asked = Some(json!({ "feedback": text }));
            let (status, body) = post_task(&self.state, id, "request-changes", asked).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }
        assert_eq!(load_task(&self.state, id).await.status, TaskStatus::ChangesRequested);
    }

    /// Resume Work, from the dashboard or through MCP.
    async fn resume(&self, id: &str, mcp: bool) {
        if mcp {
            self.mcp("execute_task", json!({ "task_id": id })).await.unwrap();
        } else {
            let (status, body) = post_task(&self.state, id, "execute", None).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }
    }

    /// The chat as it is stored: who wrote each message, and its text.
    async fn chat(&self, id: &str) -> Vec<(String, String)> {
        let text = |message: &serde_json::Value, field: &str| message[field].as_str().unwrap_or_default().to_string();
        let history = self.state.sse_emitter.get_history(id).await;
        chat_messages(&history).iter().map(|message| (text(message, "role"), text(message, "content"))).collect()
    }

    /// A start of the task's agent, or one on the user's `message`, that stands
    /// still once its worktree is there, until it is awaited.
    async fn half_prepared(&self, task: &Task, message: Option<&str>) -> Pin<Box<dyn Future<Output = ()>>> {
        let message = message.map(String::from);
        let start = mark_planning(&self.state, task, Default::default(), message).await.unwrap();
        let (state, starting_task) = (self.state.clone(), task.clone());
        let mut starting: Pin<Box<dyn Future<Output = ()>>> =
            Box::pin(async move { run_start(&state, &starting_task, &start).await });
        until_logged(&self.state, &task.id, "New worktree created", &mut starting).await;
        starting
    }

    /// The only agent that started, once it did.
    async fn the_agent(&self) -> CapturedStart {
        wait_until("the agent to start", || async { !captured(&self.state).is_empty() }).await;
        let mut starts = captured(&self.state);
        assert_eq!(starts.len(), 1);
        starts.remove(0)
    }

    /// The last agent that started, once `count` did.
    async fn agent_number(&self, count: usize) -> CapturedStart {
        wait_until("the next agent", || async { captured(&self.state).len() >= count }).await;
        let mut starts = captured(&self.state);
        assert_eq!(starts.len(), count);
        starts.remove(count - 1)
    }

    /// The run of the task's agent ends, well or not.
    async fn end_run(&self, id: &str, success: bool) {
        self.state.agent_service.end_run_for_test(&self.state.db, id, success).await;
    }

    async fn log(&self, id: &str) -> Vec<String> {
        events(&self.state.sse_emitter.get_history(id).await, SSEEventType::Log, "message")
    }

    async fn assert_canceled(&self, id: &str) {
        let task = load_task(&self.state, id).await;
        assert_eq!((task.status, task.error.as_deref()), (TaskStatus::Canceled, Some(CANCELED)));
        assert_eq!(errors(&self.state, id).await, [CANCELED]);
        assert_eq!(statuses(&self.state, id).await.last().map(String::as_str), Some("canceled"));
    }
}

/// Runs `starting` until the log of task `id` has a line that starts with `line`,
/// and no further: it stands still until it is awaited again.
async fn until_logged(state: &AppState, id: &str, line: &str, starting: &mut (impl Future<Output = ()> + Unpin)) {
    let mut events = state.sse_emitter.subscribe(id).await;
    let logged = async {
        while !events.recv().await.unwrap().data["message"]
            .as_str()
            .is_some_and(|message| message.starts_with(line))
        {}
    };
    tokio::select! {
        biased;
        _ = logged => {}
        _ = starting => panic!("the start ended before it logged: {line}"),
    }
}

#[tokio::test]
async fn both_cancels_stop_the_agent_and_leave_the_task_canceled() {
    let server = Server::new().await;
    let state = &server.state;
    for (mcp, running) in [(false, true), (true, true), (false, false), (true, false)] {
        let task = server.task(TaskStatus::Planning).await;
        if running {
            state.agent_service.track_for_test(&task.id).await;
        }
        let mut changes = state.data_emitter.subscribe();

        server.cancel(&task.id, mcp).await;

        server.assert_canceled(&task.id).await;
        assert_eq!(statuses(state, &task.id).await, ["canceled"]);
        assert_eq!(drain(&mut changes), [("task".into(), "updated".into(), task.id.clone())]);
        assert_eq!(state.agent_service.cancel_requested(&task.id).await, running);

        // What the completion of the canceled run writes.
        let outcome = task_service::AgentOutcome {
            status: TaskStatus::Failed,
            error: Some("Agent was cancelled".into()),
            changes_data: None,
            pr_url: None,
        };
        let id = task.id.clone();
        let written = state.db.call(move |conn| task_service::record_agent_outcome(conn, &id, &outcome)).await;
        assert!(!written.unwrap(), "mcp: {mcp}, running: {running}");
        server.assert_canceled(&task.id).await;
    }
}

#[tokio::test]
async fn mcp_refuses_to_cancel_a_task_with_nothing_to_cancel() {
    let server = Server::new().await;
    for status in [TaskStatus::Draft, TaskStatus::Failed, TaskStatus::Done, TaskStatus::Canceled] {
        let task = server.task(status).await;

        let refused = server.mcp("cancel_task", json!({ "task_id": task.id })).await.unwrap_err();

        assert!(refused.starts_with("No agent is currently running for this task."), "{refused}");
        let after = load_task(&server.state, &task.id).await;
        assert_eq!((after.status, after.error), (task.status, None));
        assert!(server.state.sse_emitter.get_history(&task.id).await.is_empty());
    }
}

#[tokio::test]
async fn a_cancel_while_the_agent_is_prepared_starts_no_agent() {
    let server = Server::new().await;
    let state = &server.state;
    // A first run, and one resumed with a message.
    for (mcp, feedback) in [(false, None), (true, Some(MESSAGE))] {
        let task = server.task(TaskStatus::Draft).await;
        let starting = server.half_prepared(&task, feedback).await;

        server.cancel(&task.id, mcp).await;
        starting.await;

        assert!(captured(state).is_empty(), "an agent started for a canceled task");
        assert!(!state.agent_service.is_running(&task.id).await);
        server.assert_canceled(&task.id).await;
    }
}

#[tokio::test]
async fn a_message_after_the_cancel_starts_the_agent_once_the_canceled_start_is_over() {
    let server = Server::new().await;
    let state = &server.state;
    let task = server.task(TaskStatus::Draft).await;
    let starting = server.half_prepared(&task, Some("Dropped with its start")).await;
    server.cancel(&task.id, false).await;

    assert_eq!(server.message(&task.id, MESSAGE, false).await, "agent_resumed");
    starting.await;

    // Only the agent with the user's message, which the old cancel does not stop.
    let agent = server.the_agent().await;
    assert!(agent.prompt.contains(MESSAGE) && !agent.prompt.contains("Dropped"), "{}", agent.prompt);
    assert!(!state.agent_service.cancel_requested(&task.id).await);
    assert_eq!(load_task(state, &task.id).await.status, TaskStatus::Planning);
    assert_eq!(statuses(state, &task.id).await, ["canceled", "planning"]);
    // One prepared the worktree after the other.
    let log = server.log(&task.id).await;
    assert_eq!(log.iter().filter(|line| line.starts_with("Waiting for")).count(), 1, "{log:?}");
    let steps: Vec<&str> = log
        .iter()
        .filter_map(|line| ["Setting up worktree", "Base commit captured"].into_iter().find(|step| line.starts_with(step)))
        .collect();
    assert_eq!(steps, ["Setting up worktree", "Base commit captured", "Setting up worktree", "Base commit captured"]);

    // The new agent is canceled as any other.
    server.cancel(&task.id, false).await;
    assert!(state.agent_service.cancel_requested(&task.id).await);
    assert_eq!(load_task(state, &task.id).await.status, TaskStatus::Canceled);
}

#[tokio::test]
async fn a_start_that_fails_late_changes_only_a_task_that_still_waits_for_it() {
    let server = Server::new().await;
    let state = &server.state;
    let task = server.task(TaskStatus::Draft).await;
    let fail = |start: PendingStart| {
        let (state, id) = (state.clone(), task.id.clone());
        async move { record_start_failed(&state, &id, &start, &AppError::Validation("no such branch".into())).await }
    };

    let first = mark_planning(state, &task, Default::default(), None).await.unwrap();
    server.cancel(&task.id, false).await;
    fail(first.clone()).await;
    server.assert_canceled(&task.id).await;

    // The user sent a message meanwhile.
    let canceled = load_task(state, &task.id).await;
    let second = mark_planning(state, &canceled, Default::default(), Some(MESSAGE.into())).await.unwrap();
    fail(first).await;
    assert_eq!(load_task(state, &task.id).await.status, TaskStatus::Planning);
    assert_eq!(statuses(state, &task.id).await, ["canceled"]);

    let mut changes = state.data_emitter.subscribe();
    fail(second).await;
    let failed = load_task(state, &task.id).await;
    assert_eq!(failed.status, TaskStatus::Failed);
    assert!(failed.error.unwrap().contains("no such branch"));
    assert_eq!(statuses(state, &task.id).await, ["canceled", "failed"]);
    assert_eq!(errors(state, &task.id).await.len(), 2);
    assert_eq!(drain(&mut changes), [("task".into(), "updated".into(), task.id.clone())]);
}

#[tokio::test]
async fn a_start_read_before_the_cancel_is_refused() {
    let server = Server::new().await;
    let state = &server.state;
    let read = server.task(TaskStatus::Draft).await;
    server.cancel(&read.id, false).await;

    let refused = launch_agent(state, &read, Default::default(), None).await;

    assert!(matches!(refused, Err(AppError::Conflict(_))), "{refused:?}");
    server.assert_canceled(&read.id).await;
}

#[tokio::test]
async fn deleting_the_task_while_its_agent_is_prepared_starts_no_agent() {
    let server = Server::new().await;
    let state = &server.state;
    for mcp in [false, true] {
        let task = server.task(TaskStatus::Draft).await;
        let starting = server.half_prepared(&task, None).await;

        if mcp {
            server.mcp("delete_task", json!({ "task_id": task.id })).await.unwrap();
        } else {
            let (status, body) = call(state, Method::DELETE, &format!("/api/tasks/{}", task.id), None).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        }
        starting.await;

        assert!(captured(state).is_empty(), "an agent started for a deleted task");
        assert!(statuses(state, &task.id).await.is_empty());
    }
}

#[tokio::test]
async fn every_way_to_start_the_agent_starts_it() {
    let server = Server::new().await;
    let state = &server.state;
    for (mcp, action, status) in [
        (false, "start", TaskStatus::Draft),
        (false, "execute", TaskStatus::ChangesRequested),
        (false, "feedback", TaskStatus::AwaitingReview),
        (true, "start_task", TaskStatus::Draft),
        (true, "execute_task", TaskStatus::ChangesRequested),
        (true, "send_feedback", TaskStatus::AwaitingReview),
        (true, "send_feedback", TaskStatus::PlanReview),
    ] {
        let task = server.task(status).await;
        let before = captured(state).len();

        if mcp {
            server.mcp(action, json!({ "task_id": task.id, "message": MESSAGE })).await.unwrap();
        } else {
            let (status, body) = post_task(state, &task.id, action, Some(json!({ "message": MESSAGE }))).await;
            assert_eq!(status, StatusCode::OK, "{action}: {body}");
        }

        wait_until(action, || async { captured(state).len() > before }).await;
        let start = captured(state).pop().unwrap();
        assert_eq!(start.entity_id, task.id);
        assert_eq!(start.prompt.contains(MESSAGE), action.contains("feedback"), "{action}");
        let after = load_task(state, &task.id).await;
        assert_eq!(after.status, TaskStatus::Planning, "{action}");
        assert_eq!(after.branch_name.is_some(), action.starts_with("start"), "{action}");
        assert_eq!(statuses(state, &task.id).await, ["planning"], "{action}");
    }
}

/// The title's slug is cut at byte 40, which is inside a `ñ`.
#[tokio::test]
async fn a_long_title_with_accents_gives_a_branch_cut_between_letters() {
    let server = Server::new().await;
    let state = &server.state;
    for (mcp, action) in [(false, "start"), (true, "start_task")] {
        let task = server.task(TaskStatus::Draft).await;
        set_field(state, &task.id, "title", Some(format!("A{}", "Ñ".repeat(30)))).await;
        let before = captured(state).len();

        if mcp {
            server.mcp(action, json!({ "task_id": task.id })).await.unwrap();
        } else {
            let (status, body) = post_task(state, &task.id, action, None).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }

        wait_until(action, || async { captured(state).len() > before }).await;
        let branch = load_task(state, &task.id).await.branch_name;
        assert_eq!(branch, Some(format!("feature/a{}-{}", "ñ".repeat(19), &task.id[..8])), "{action}");
    }
}

// ------------------------------------------------------- nothing the user asked is lost

const TASK_PROMPT: &str = "Implement the following task";
const RESUME_PROMPT: &str = "received reviewer feedback";

#[tokio::test]
async fn messages_sent_while_the_agent_is_prepared_all_reach_it() {
    for mcp in [false, true] {
        let server = Server::new().await;
        let task = server.task(TaskStatus::AwaitingReview).await;
        let starting = server.half_prepared(&task, Some("First: use a table")).await;

        assert_eq!(server.message(&task.id, "Second: sort it", mcp).await, "agent_resumed");
        assert_eq!(server.message(&task.id, "Third: add a filter", mcp).await, "agent_resumed");
        starting.await;

        let prompt = server.the_agent().await.prompt;
        assert!(prompt.contains(RESUME_PROMPT), "{prompt}");
        let at = |text: &str| prompt.find(text).unwrap_or_else(|| panic!("{text} is lost: {prompt}"));
        assert!(at("First:") < at("Second:") && at("Second:") < at("Third:"), "{prompt}");
        assert_eq!(prompt.matches("First:").count(), 1);
        assert_eq!(load_task(&server.state, &task.id).await.status, TaskStatus::Planning);
        assert!(errors(&server.state, &task.id).await.is_empty());
    }
}

#[tokio::test]
async fn a_message_while_a_first_run_is_prepared_is_added_to_its_task() {
    let server = Server::new().await;
    let task = server.task(TaskStatus::Draft).await;
    let starting = server.half_prepared(&task, None).await;

    assert_eq!(server.message(&task.id, MESSAGE, false).await, "agent_resumed");
    starting.await;

    let prompt = server.the_agent().await.prompt;
    assert!(prompt.contains(TASK_PROMPT) && prompt.contains("Add it") && prompt.contains(MESSAGE), "{prompt}");
}

#[tokio::test]
async fn a_message_whose_start_failed_goes_with_the_retry() {
    let server = Server::new().await;
    let state = &server.state;
    let task = server.task(TaskStatus::AwaitingReview).await;
    set_field(state, &task.id, "repository_id", None).await;
    assert_eq!(server.message(&task.id, MESSAGE, false).await, "agent_resumed");
    wait_until("the start to fail", || async { load_task(state, &task.id).await.status == TaskStatus::Failed }).await;
    set_field(state, &task.id, "repository_id", Some("repo-1".into())).await;

    let (status, body) = post_task(state, &task.id, "execute", None).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    let prompt = server.the_agent().await.prompt;
    assert!(prompt.contains(TASK_PROMPT) && prompt.contains(MESSAGE), "{prompt}");
}

async fn set_field(state: &AppState, id: &str, column: &'static str, value: Option<String>) {
    let id = id.to_string();
    state
        .db
        .call(move |conn| {
            let sql = format!("UPDATE tasks SET {column} = ?2 WHERE id = ?1");
            Ok(conn.execute(&sql, rusqlite::params![id, value])?)
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn the_changes_the_user_requested_reach_the_resumed_agent() {
    for mcp in [false, true] {
        let server = Server::new().await;
        let task = server.task(TaskStatus::AwaitingReview).await;
        server.request_changes(&task.id, MESSAGE, mcp).await;

        server.resume(&task.id, mcp).await;

        let prompt = server.the_agent().await.prompt;
        assert!(prompt.contains(RESUME_PROMPT) && prompt.contains(MESSAGE), "mcp: {mcp}: {prompt}");
        assert!(!prompt.contains("Changes requested:"), "{prompt}");
        // It is a message of the chat now, and no error of a task that may end well.
        let after = load_task(&server.state, &task.id).await;
        assert_eq!((after.status, after.error), (TaskStatus::Planning, None));
        assert_eq!(server.chat(&task.id).await, [("user".to_string(), MESSAGE.to_string())]);
    }
}

#[tokio::test]
async fn a_message_instead_of_resume_goes_with_the_requested_changes() {
    for mcp in [false, true] {
        let server = Server::new().await;
        let task = server.task(TaskStatus::AwaitingReview).await;
        server.request_changes(&task.id, "First: use a table", mcp).await;

        assert_eq!(server.message(&task.id, "Second: sort it", mcp).await, "agent_resumed");

        let prompt = server.the_agent().await.prompt;
        let at = |text: &str| prompt.find(text).unwrap_or_else(|| panic!("{text} is lost: {prompt}"));
        assert!(prompt.contains(RESUME_PROMPT) && at("First:") < at("Second:"), "{prompt}");
        assert_eq!(load_task(&server.state, &task.id).await.error, None);
    }
}

/// With its text where the dashboard reads it.
#[tokio::test]
async fn a_message_that_starts_the_agent_shows_in_the_chat() {
    for mcp in [false, true] {
        for (status, answer) in [(TaskStatus::AwaitingReview, "agent_resumed"), (TaskStatus::PlanReview, "plan_approved")] {
            let server = Server::new().await;
            let task = server.task(status).await;
            let answered = server.message(&task.id, MESSAGE, mcp).await;
            if mcp {
                assert_eq!(answered, answer);
            }
            assert_eq!(server.chat(&task.id).await, [("user".to_string(), MESSAGE.to_string())], "mcp: {mcp}, {answer}");
        }
    }
}

#[tokio::test]
async fn requested_changes_whose_start_failed_go_with_the_retry() {
    for mcp in [false, true] {
        let server = Server::new().await;
        let state = &server.state;
        let task = server.task(TaskStatus::AwaitingReview).await;
        server.request_changes(&task.id, MESSAGE, mcp).await;
        set_field(state, &task.id, "repository_id", None).await;
        server.resume(&task.id, mcp).await;
        wait_until("the start to fail", || async { load_task(state, &task.id).await.status == TaskStatus::Failed }).await;
        let reason = load_task(state, &task.id).await.error.unwrap();
        assert!(reason.contains("repository_id"), "{reason}");
        set_field(state, &task.id, "repository_id", Some("repo-1".into())).await;

        server.resume(&task.id, mcp).await;

        let prompt = server.the_agent().await.prompt;
        assert_eq!(prompt.matches(MESSAGE).count(), 1, "{prompt}");
        assert_eq!(load_task(state, &task.id).await.error, None);
    }
}

#[tokio::test]
async fn what_the_user_asked_of_a_run_that_failed_goes_with_the_retry() {
    for mcp in [false, true] {
        let server = Server::new().await;
        let task = server.task(TaskStatus::AwaitingReview).await;
        server.request_changes(&task.id, MESSAGE, mcp).await;
        server.resume(&task.id, mcp).await;
        server.the_agent().await;

        // However many times it fails.
        for retry in [2, 3] {
            server.end_run(&task.id, false).await;
            assert_eq!(load_task(&server.state, &task.id).await.status, TaskStatus::Failed);
            server.resume(&task.id, mcp).await;

            let prompt = server.agent_number(retry).await.prompt;
            assert_eq!(prompt.matches(MESSAGE).count(), 1, "{prompt}");
        }
    }
}

#[tokio::test]
async fn what_the_user_asked_of_a_run_that_did_not_fail_is_not_asked_again() {
    for canceled in [false, true] {
        let server = Server::new().await;
        let state = &server.state;
        let task = server.task(TaskStatus::AwaitingReview).await;
        server.message(&task.id, "First: use a table", false).await;
        server.the_agent().await;
        if canceled {
            server.cancel(&task.id, false).await;
        }
        server.end_run(&task.id, true).await;

        // Neither by the next start, nor by the retry of one that fails.
        set_field(state, &task.id, "repository_id", None).await;
        server.message(&task.id, "Second: sort it", false).await;
        wait_until("the start to fail", || async { load_task(state, &task.id).await.status == TaskStatus::Failed }).await;
        set_field(state, &task.id, "repository_id", Some("repo-1".into())).await;
        server.resume(&task.id, false).await;

        let prompt = server.agent_number(2).await.prompt;
        assert!(prompt.contains("Second:") && !prompt.contains("First:"), "canceled: {canceled}: {prompt}");
    }
}

/// The later message goes to the agent that runs, or is not delivered: what the
/// run was asked is still the first one.
#[tokio::test]
async fn a_message_that_comes_as_the_agent_starts_does_not_replace_what_its_run_was_asked() {
    let server = Server::new().await;
    let state = &server.state;
    let task = server.task(TaskStatus::AwaitingReview).await;
    server.message(&task.id, "First: use a table", false).await;
    server.the_agent().await;
    let start = mark_planning(state, &task, Default::default(), Some("Second: sort it".into())).await.unwrap();
    run_start(state, &task, &start).await;
    server.end_run(&task.id, false).await;

    server.resume(&task.id, false).await;

    let prompt = server.agent_number(2).await.prompt;
    assert!(prompt.contains("First:") && !prompt.contains("Second:"), "{prompt}");
}

#[tokio::test]
async fn a_message_to_an_agent_that_cannot_take_it_is_refused_and_not_stored() {
    let server = Server::new().await;
    let state = &server.state;
    let task = server.task(TaskStatus::Planning).await;
    state.agent_service.track_for_test(&task.id).await;
    let mut changes = state.data_emitter.subscribe();

    let (status, body) = post_task(state, &task.id, "feedback", Some(json!({ "message": MESSAGE }))).await;
    assert_eq!((status, body), (StatusCode::CONFLICT, json!({ "error": "Conflict", "message": CANT_TAKE_IT })));
    let refused = server.mcp("send_feedback", json!({ "task_id": task.id, "message": MESSAGE })).await;
    assert_eq!(refused, Err(format!("send_feedback: Conflict: {CANT_TAKE_IT}")));

    assert!(state.sse_emitter.get_history(&task.id).await.is_empty());
    assert!(drain(&mut changes).is_empty());
    assert_eq!(load_task(state, &task.id).await.status, TaskStatus::Planning);
}

/// And not the one that the user chose for the next run meanwhile.
#[tokio::test]
async fn the_agent_that_runs_decides_whether_it_takes_a_message() {
    for (runs, next, taken) in [("copilot", "claude-code", true), ("claude-code", "copilot", false)] {
        let server = Server::new().await;
        let task = server.task(TaskStatus::Draft).await;
        set_field(&server.state, &task.id, "agent_type", Some(runs.into())).await;
        post_task(&server.state, &task.id, "start", None).await;
        server.the_agent().await;
        set_field(&server.state, &task.id, "agent_type", Some(next.into())).await;

        let message = Some(json!({ "message": MESSAGE }));
        let (status, body) = post_task(&server.state, &task.id, "feedback", message).await;

        let (expected, stored) = if taken { (StatusCode::OK, 1) } else { (StatusCode::CONFLICT, 0) };
        assert_eq!(status, expected, "{runs}: {body}");
        assert_eq!(server.chat(&task.id).await.len(), stored, "{runs}");
    }
}

#[tokio::test]
async fn a_message_right_after_canceling_a_running_agent_starts_the_next_one_when_it_is_gone() {
    for mcp in [false, true] {
        let server = Server::new().await;
        let state = &server.state;
        let task = server.task(TaskStatus::Planning).await;
        state.agent_service.track_for_test(&task.id).await;
        server.cancel(&task.id, mcp).await;

        // Its process is still ending.
        assert_eq!(server.message(&task.id, "First: use a table", mcp).await, "agent_resumed");
        wait_until("the start to wait", || async {
            server.log(&task.id).await.iter().any(|line| line.starts_with("Waiting for"))
        })
        .await;
        assert_eq!(server.message(&task.id, "Second: sort it", mcp).await, "agent_resumed");
        assert!(captured(state).is_empty());
        state.agent_service.untrack_for_test(&task.id).await;

        let agent = server.the_agent().await;
        assert!(agent.prompt.contains("First:") && agent.prompt.contains("Second:"), "{}", agent.prompt);
        assert!(!state.agent_service.cancel_requested(&task.id).await);
        assert_eq!(load_task(state, &task.id).await.status, TaskStatus::Planning);
        assert_eq!(statuses(state, &task.id).await, ["canceled", "planning", "planning"]);
    }
}

#[tokio::test]
async fn a_start_that_waits_for_a_canceled_agent_ends_when_it_is_canceled() {
    let server = Server::new().await;
    let state = &server.state;
    let task = server.task(TaskStatus::Planning).await;
    state.agent_service.track_for_test(&task.id).await;
    server.cancel(&task.id, false).await;
    let canceled = load_task(state, &task.id).await;
    let start = mark_planning(state, &canceled, Default::default(), Some(MESSAGE.into())).await.unwrap();
    let mut starting = Box::pin(run_start(state, &canceled, &start));
    until_logged(state, &task.id, "Waiting for", &mut starting).await;

    server.cancel(&task.id, false).await;

    // The agent is not gone yet.
    tokio::time::timeout(Duration::from_secs(10), starting).await.expect("the start still waits");
    assert!(captured(state).is_empty());
    let after = load_task(state, &task.id).await;
    assert_eq!((after.status, after.error.as_deref()), (TaskStatus::Canceled, Some(CANCELED)));
}

/// The message found no agent, but the start before it got its agent running
/// before the message's own start began.
#[tokio::test]
async fn a_message_that_comes_as_the_agent_starts_goes_to_that_agent_or_the_user_is_told() {
    for (agent, taken) in [("copilot", true), ("claude-code", false)] {
        let server = Server::new().await;
        let state = &server.state;
        let task = server.task(TaskStatus::AwaitingReview).await;
        set_field(state, &task.id, "agent_type", Some(agent.into())).await;
        server.message(&task.id, "First: use a table", false).await;
        server.the_agent().await;

        let start = mark_planning(state, &task, Default::default(), Some("Second: sort it".into())).await.unwrap();
        run_start(state, &task, &start).await;

        assert_eq!(captured(state).len(), 1);
        assert!(errors(state, &task.id).await.is_empty());
        assert_eq!(load_task(state, &task.id).await.status, TaskStatus::Planning);
        let told: Vec<_> = server.chat(&task.id).await.into_iter().filter(|(role, _)| role == "system").collect();
        if taken {
            assert!(told.is_empty(), "{told:?}");
        } else {
            assert_eq!(told.len(), 1, "{told:?}");
            assert!(told[0].1.starts_with("Your last message did not reach the agent"), "{told:?}");
        }

        // It is not sent again to the next agent.
        state.agent_service.untrack_for_test(&task.id).await;
        server.message(&task.id, "Third: add a filter", false).await;
        wait_until("the next agent", || async { captured(state).len() == 2 }).await;
        let prompt = &captured(state)[1].prompt;
        assert!(prompt.contains("Third:") && !prompt.contains("First:") && !prompt.contains("Second:"), "{prompt}");
    }
}

#[tokio::test]
async fn a_resumed_task_keeps_no_error_of_what_stopped_it() {
    let server = Server::new().await;
    let state = &server.state;
    let task = server.task(TaskStatus::Planning).await;
    server.cancel(&task.id, false).await;

    server.message(&task.id, MESSAGE, false).await;

    let resumed = load_task(state, &task.id).await;
    assert_eq!((resumed.status, resumed.error), (TaskStatus::Planning, None));
}

#[test]
fn the_mcp_tools_say_how_a_canceled_task_runs_again() {
    let tools = crate::mcp::tools::tool_definitions();
    let description = |name: &str| {
        let tool = tools["tools"].as_array().unwrap().iter().find(|tool| tool["name"] == name).unwrap();
        tool["description"].as_str().unwrap().to_string()
    };
    assert!(description("cancel_task").contains("send_feedback"));
    assert!(description("send_feedback").contains("'canceled'"));
}

// ------------------------------------------------------- a run that the server's stop cut

#[tokio::test]
async fn a_task_whose_run_a_restart_cut_fails_and_its_retry_reuses_the_worktree() {
    let server = Server::new().await;
    let state = &server.state;
    let task = server.task(TaskStatus::Draft).await;
    let (status, body) = post_task(state, &task.id, "start", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let cut = server.the_agent().await;

    state.agent_service.untrack_for_test(&task.id).await;
    reset_interrupted_runs(&state.db).await;

    let failed = load_task(state, &task.id).await;
    assert_eq!((failed.status, failed.error.as_deref()), (TaskStatus::Failed, Some(INTERRUPTED)));
    let id = task.id.clone();
    let stored = state.db.call(move |conn| task_event_service::get_events_for_entity(conn, &id)).await.unwrap();
    assert_eq!(events(&stored, SSEEventType::Error, "message"), [INTERRUPTED]);

    server.resume(&task.id, false).await;

    assert_eq!(server.agent_number(2).await.cwd, cut.cwd);
    let log = server.log(&task.id).await;
    assert!(log.iter().any(|line| line.starts_with("Reusing existing worktree")), "{log:?}");
    let retried = load_task(state, &task.id).await;
    assert_eq!((retried.status, retried.error), (TaskStatus::Planning, None));
}

const INTERRUPTED: &str = "The server stopped while the agent was working. Retry to run it again.";

#[tokio::test]
async fn a_restart_changes_only_the_standard_tasks_whose_agent_worked() {
    let server = Server::new().await;
    let state = &server.state;
    let mut tasks = Vec::new();
    for status in [
        "draft", "backlog", "refining", "pending_approval", "approved", "plan_review", "review", "awaiting_review",
        "merge_conflicts", "changes_requested", "pr_created", "done", "failed", "canceled", "planning", "coding",
        "in_progress",
    ] {
        tasks.push((server.task(status.parse().unwrap()).await, matches!(status, "planning" | "coding" | "in_progress")));
    }
    // Its chain settles a card.
    let card = server.task(TaskStatus::InProgress).await;
    set_field(state, &card.id, "kind", Some("spec_task".into())).await;
    tasks.push((card, false));

    reset_interrupted_runs(&state.db).await;

    for (before, cut) in tasks {
        let after = load_task(state, &before.id).await;
        let expected = if cut { (TaskStatus::Failed, Some(INTERRUPTED.to_string())) } else { (before.status.clone(), None) };
        assert_eq!((after.status, after.error), expected, "{}", before.status);
    }
}

// ------------------------------------------------------- the agent a task runs with

const OPENROUTER_CANT: &str = "OpenRouter can't run tasks. Pick Claude Code, Codex, Copilot, Gemini or MiniMax.";
const UNKNOWN_AGENT: &str = "Unknown agent \"bogus\". Pick Claude Code, Codex, Copilot, Gemini or MiniMax.";

/// What the prompt of a Codex run has, and no Claude Code run.
const CODEX_INSTRUCTIONS: &str = "## IMPORTANT -- Direct Execution Required";

/// Stores the default agent and model of Settings (`None` deletes them), as
/// PATCH /api/setup/settings does, but with no check: also a value stored
/// before the check, or by a version that knew other agents.
async fn set_default_agent(state: &AppState, agent: Option<&str>, model: Option<&str>) {
    use crate::services::settings_service;
    let (agent, model) = (agent.map(String::from), model.map(String::from));
    state
        .db
        .call(move |conn| {
            for (key, value) in [("default_agent_type", agent), ("default_agent_model", model)] {
                match value {
                    Some(value) => settings_service::set_setting(conn, key, &value)?,
                    None => settings_service::delete_setting(conn, key)?,
                }
            }
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_task_runs_with_its_own_agent_whatever_the_default_agent() {
    let server = Server::new().await;
    let state = &server.state;
    set_default_agent(state, Some("gemini"), Some("gemini-2.5-pro")).await;
    let runs = [
        ("claude-code", AgentType::ClaudeCode),
        ("codex", AgentType::Codex),
        ("copilot", AgentType::Copilot),
        ("gemini", AgentType::Gemini),
    ];
    for (n, (agent, expected)) in runs.into_iter().enumerate() {
        let task = server.task(TaskStatus::Draft).await;
        set_field(state, &task.id, "agent_type", Some(agent.into())).await;

        let (status, body) = post_task(state, &task.id, "start", None).await;

        assert_eq!(status, StatusCode::OK, "{agent}: {body}");
        let run = server.agent_number(n + 1).await;
        // The default's model is the default's: the task's agent runs its own default.
        assert_eq!((run.entity_id, run.agent_type, run.model), (task.id, expected, None), "{agent}");
    }
}

/// A task with no agent ("Default" in the drawer) runs with the default agent
/// of Settings, however it is started: a first run, a retry, a resume on the
/// changes requested or on the user's message, from the dashboard and through
/// MCP. Its prompt is the one for that agent.
#[tokio::test]
async fn a_task_without_an_agent_runs_with_the_default_agent_of_settings_every_way_it_starts() {
    let server = Server::new().await;
    let state = &server.state;
    set_default_agent(state, Some("codex"), None).await;
    let starts = [
        (false, "start", TaskStatus::Draft),
        (false, "execute", TaskStatus::Failed),
        (false, "execute", TaskStatus::ChangesRequested),
        (false, "feedback", TaskStatus::AwaitingReview),
        (true, "start_task", TaskStatus::Draft),
        (true, "execute_task", TaskStatus::ChangesRequested),
        (true, "send_feedback", TaskStatus::AwaitingReview),
    ];
    for (n, (mcp, action, status)) in starts.into_iter().enumerate() {
        let task = server.task(status).await;

        if mcp {
            server.mcp(action, json!({ "task_id": task.id, "message": MESSAGE })).await.unwrap();
        } else {
            let (status, body) = post_task(state, &task.id, action, Some(json!({ "message": MESSAGE }))).await;
            assert_eq!(status, StatusCode::OK, "{action}: {body}");
        }

        let run = server.agent_number(n + 1).await;
        assert_eq!((run.entity_id, run.agent_type, run.model), (task.id, AgentType::Codex, None), "{action}");
        assert!(run.prompt.contains(CODEX_INSTRUCTIONS), "{action}: {}", run.prompt);
    }
}

/// With no default agent, or one that can't run tasks (OpenRouter, a name the
/// server does not know), a task with no agent runs Claude Code as before, and
/// without the default's model, which is not Claude Code's.
#[tokio::test]
async fn a_task_without_an_agent_runs_claude_code_when_settings_has_no_default_that_runs_tasks() {
    let server = Server::new().await;
    let state = &server.state;
    let defaults = [
        (None, None),
        (None, Some("gpt-5.2-codex")),
        (Some("openrouter"), Some("anthropic/claude-x:free")),
        (Some("bogus"), Some("gpt-5.2-codex")),
    ];
    for (n, (agent, model)) in defaults.into_iter().enumerate() {
        set_default_agent(state, agent, model).await;
        let task = server.task(TaskStatus::Draft).await;

        let (status, body) = post_task(state, &task.id, "start", None).await;

        assert_eq!(status, StatusCode::OK, "{agent:?}: {body}");
        let run = server.agent_number(n + 1).await;
        assert_eq!((run.entity_id, run.agent_type, run.model), (task.id, AgentType::ClaudeCode, None), "{agent:?}");
        assert!(!run.prompt.contains(CODEX_INSTRUCTIONS), "{agent:?}: {}", run.prompt);
    }
}

/// A task stored with an agent the server has no runner for (OpenRouter, which
/// is only set up and detected, or a name it does not know) fails as it starts,
/// however it is started, as a MiniMax task without its key does. No agent
/// runs: never Claude Code in its place, and no worktree is prepared for it.
#[tokio::test]
async fn an_agent_that_cannot_run_tasks_fails_every_way_to_start_it() {
    let server = Server::new().await;
    let state = &server.state;
    for (agent, reason) in [("openrouter", OPENROUTER_CANT), ("bogus", UNKNOWN_AGENT)] {
        for (mcp, action, status) in [
            (false, "start", TaskStatus::Draft),
            (false, "execute", TaskStatus::Failed),
            (false, "execute", TaskStatus::ChangesRequested),
            (false, "feedback", TaskStatus::AwaitingReview),
            (true, "start_task", TaskStatus::Draft),
            (true, "execute_task", TaskStatus::ChangesRequested),
            (true, "send_feedback", TaskStatus::AwaitingReview),
        ] {
            let task = server.task(status).await;
            set_field(state, &task.id, "agent_type", Some(agent.into())).await;

            if mcp {
                server.mcp(action, json!({ "task_id": task.id, "message": MESSAGE })).await.unwrap();
            } else {
                let (status, body) = post_task(state, &task.id, action, Some(json!({ "message": MESSAGE }))).await;
                assert_eq!(status, StatusCode::OK, "{agent} {action}: {body}");
            }

            let what = format!("{agent} {action} to fail or start an agent");
            wait_until(&what, || async {
                !captured(state).is_empty() || load_task(state, &task.id).await.status == TaskStatus::Failed
            })
            .await;
            let ran: Vec<AgentType> = captured(state).into_iter().map(|start| start.agent_type).collect();
            assert!(ran.is_empty(), "{agent} {action} ran {ran:?}");
            let expected = format!("Validation error: {reason}");
            let failed = load_task(state, &task.id).await;
            assert_eq!((failed.status, failed.error), (TaskStatus::Failed, Some(expected.clone())), "{agent} {action}");
            assert_eq!(errors(state, &task.id).await, [expected], "{agent} {action}");
            assert_eq!(statuses(state, &task.id).await, ["planning", "failed"], "{agent} {action}");
            let log = server.log(&task.id).await;
            assert!(!log.iter().any(|line| line.starts_with("Setting up worktree")), "{agent} {action}: {log:?}");
        }
    }
}

/// Creating or editing a task with such an agent is refused, from the dashboard
/// and through MCP, and stores nothing. The agents that run, and "Default", are
/// taken.
#[tokio::test]
async fn an_agent_that_cannot_run_tasks_is_refused_when_a_task_is_created_or_edited() {
    let server = Server::new().await;
    let state = &server.state;
    let task = server.task(TaskStatus::Draft).await;
    let new_task = |agent: &str| json!({ "repository_id": "repo-1", "user_input": "Add a page", "agent_type": agent });
    let refused = |reason: &str| (StatusCode::BAD_REQUEST, json!({ "error": "Bad Request", "message": reason }));
    let edit = format!("/api/tasks/{}", task.id);

    for (agent, reason) in [("openrouter", OPENROUTER_CANT), ("bogus", UNKNOWN_AGENT)] {
        assert_eq!(call(state, Method::POST, "/api/tasks", Some(new_task(agent))).await, refused(reason));
        assert_eq!(call(state, Method::PATCH, &edit, Some(json!({ "agent_type": agent }))).await, refused(reason));
        let created = server.mcp("create_task", new_task(agent)).await;
        assert_eq!(created, Err(format!("Error creating task: Validation error: {reason}")));
        let updated = server.mcp("update_task", json!({ "task_id": task.id, "agent_type": agent })).await;
        assert_eq!(updated, Err(format!("Error updating task: Validation error: {reason}")));
    }
    let (_, all) = call(state, Method::GET, "/api/tasks", None).await;
    assert_eq!(all.as_array().unwrap().len(), 1, "{all}");
    assert_eq!(load_task(state, &task.id).await.agent_type, None);

    let (status, created) = call(state, Method::POST, "/api/tasks", Some(new_task("minimax"))).await;
    assert_eq!((status, created["agent_type"].as_str()), (StatusCode::CREATED, Some("minimax")), "{created}");
    server.mcp("create_task", new_task("gemini")).await.unwrap();
    let (status, body) = call(state, Method::PATCH, &edit, Some(json!({ "agent_type": "codex" }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    server.mcp("update_task", json!({ "task_id": task.id, "agent_type": "copilot" })).await.unwrap();
    assert_eq!(load_task(state, &task.id).await.agent_type.as_deref(), Some("copilot"));
    let (status, body) = call(state, Method::PATCH, &edit, Some(json!({ "agent_type": null }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(load_task(state, &task.id).await.agent_type, None);
}
