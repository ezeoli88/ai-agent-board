use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("Validation error: {0}")]
    Validation(String),

    #[error("Not found: {0}")]
    NotFound(String),

    #[error("Conflict: {0}")]
    Conflict(String),

    #[error("Unauthorized: {0}")]
    Unauthorized(String),

    #[error("Database error: {0}")]
    Database(#[from] rusqlite::Error),

    #[error("Internal error: {0}")]
    Internal(#[from] anyhow::Error),

    #[error("Join error: {0}")]
    Join(#[from] tokio::task::JoinError),

    /// A checkout precondition failed (HTTP 409). `code` is a stable machine
    /// code such as `DIRTY_TREE`; `files` become `details` entries.
    #[error("{message}")]
    Precondition {
        code: &'static str,
        message: String,
        files: Vec<String>,
    },
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, error_message) = match &self {
            AppError::Validation(msg) => (StatusCode::BAD_REQUEST, msg.clone()),
            AppError::NotFound(msg) => (StatusCode::NOT_FOUND, msg.clone()),
            AppError::Conflict(msg) => (StatusCode::CONFLICT, msg.clone()),
            AppError::Unauthorized(msg) => (StatusCode::UNAUTHORIZED, msg.clone()),
            AppError::Precondition { message, .. } => (StatusCode::CONFLICT, message.clone()),
            AppError::Database(e) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Database error: {e}"),
            ),
            AppError::Internal(e) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Internal error: {e}"),
            ),
            AppError::Join(e) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Task join error: {e}"),
            ),
        };

        let mut body = json!({
            "error": status.canonical_reason().unwrap_or("Error"),
            "message": error_message,
        });
        if let AppError::Precondition { code, files, .. } = &self {
            body["code"] = json!(code);
            body["details"] = files
                .iter()
                .map(|file| json!({"field": "files", "message": file}))
                .collect();
        }

        (status, Json(body)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn body_of(error: AppError) -> (StatusCode, serde_json::Value) {
        let response = error.into_response();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    #[tokio::test]
    async fn precondition_renders_a_409_with_code_and_file_details() {
        let (status, body) = body_of(AppError::Precondition {
            code: "DIRTY_TREE",
            message: "The checkout has uncommitted changes. Commit or stash them first.".into(),
            files: vec!["a.txt".into(), "sub/b c.txt".into()],
        })
        .await;

        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            body,
            json!({
                "error": "Conflict",
                "message": "The checkout has uncommitted changes. Commit or stash them first.",
                "code": "DIRTY_TREE",
                "details": [
                    {"field": "files", "message": "a.txt"},
                    {"field": "files", "message": "sub/b c.txt"},
                ],
            })
        );
    }

    #[tokio::test]
    async fn precondition_without_files_has_empty_details() {
        let (status, body) = body_of(AppError::Precondition {
            code: "WRONG_BRANCH",
            message: "The checkout is on `main`. Switch to `spec/x` first.".into(),
            files: vec![],
        })
        .await;

        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            body,
            json!({
                "error": "Conflict",
                "message": "The checkout is on `main`. Switch to `spec/x` first.",
                "code": "WRONG_BRANCH",
                "details": [],
            })
        );
    }

    #[test]
    fn precondition_displays_only_its_message() {
        let error = AppError::Precondition {
            code: "HEAD_MOVED",
            message: "The spec branch moved.".into(),
            files: vec![],
        };
        assert_eq!(error.to_string(), "The spec branch moved.");
    }

    #[tokio::test]
    async fn existing_variants_keep_their_body() {
        let (status, body) = body_of(AppError::Conflict("Already running".into())).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            body,
            json!({"error": "Conflict", "message": "Already running"})
        );
    }
}
