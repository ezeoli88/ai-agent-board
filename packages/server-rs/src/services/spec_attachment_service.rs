//! Attachments for specs: files stored under the data dir, outside any repo.
//!
//! Files live at `<base_dir>/<spec_id>/<attachment_id>-<safe name>`; the
//! `spec_attachments` table (migration 15) records them.

use std::path::Path;

use rusqlite::{params, Connection, Row};
use tracing::warn;

use crate::error::AppError;
use crate::models::sdd::SpecAttachment;

pub const MAX_ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;

const ATTACHMENT_COLUMNS: &str =
    "id, spec_id, filename, mime_type, size_bytes, stored_path, created_at";

fn row_to_attachment(row: &Row) -> rusqlite::Result<SpecAttachment> {
    Ok(SpecAttachment {
        id: row.get(0)?,
        spec_id: row.get(1)?,
        filename: row.get(2)?,
        mime_type: row.get(3)?,
        size_bytes: row.get(4)?,
        stored_path: row.get(5)?,
        created_at: row.get(6)?,
    })
}

/// Validates an upload. Returns the safe basename and the mime type.
pub fn validate_attachment(
    filename: &str,
    size: usize,
) -> Result<(String, &'static str), AppError> {
    let base = filename
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim();
    if base.is_empty() || base == "." || base == ".." || base.contains("..") {
        return Err(AppError::Validation("Invalid attachment file name".into()));
    }
    if base.chars().any(|c| c.is_control() || matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|')) {
        return Err(AppError::Validation(
            "Attachment file name contains invalid characters".into(),
        ));
    }
    let ext = base
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    let mime = match ext.as_str() {
        "md" => "text/markdown",
        "txt" => "text/plain",
        "html" | "htm" => "text/html",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "pdf" => "application/pdf",
        _ => {
            return Err(AppError::Validation(format!(
                "Unsupported attachment type '.{ext}'. Allowed: .md, .txt, .html, .htm, .png, .jpg, .jpeg, .pdf"
            )))
        }
    };
    if size > MAX_ATTACHMENT_BYTES {
        return Err(AppError::Validation(format!(
            "Attachment '{base}' is larger than {} MB",
            MAX_ATTACHMENT_BYTES / (1024 * 1024)
        )));
    }
    Ok((base.to_string(), mime))
}

/// Validates, writes the file and records the row. The file is removed if
/// the insert fails.
pub fn save_attachment(
    conn: &Connection,
    base_dir: &Path,
    spec_id: &str,
    filename: &str,
    bytes: &[u8],
) -> Result<SpecAttachment, AppError> {
    let (safe_name, mime) = validate_attachment(filename, bytes.len())?;

    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM specs WHERE id = ?1)",
        params![spec_id],
        |r| r.get(0),
    )?;
    if !exists {
        return Err(AppError::NotFound(format!("Spec not found: {spec_id}")));
    }

    let id = uuid::Uuid::new_v4().to_string();
    let dir = base_dir.join(spec_id);
    std::fs::create_dir_all(&dir)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("create attachment dir: {e}")))?;
    let path = dir.join(format!("{id}-{safe_name}"));
    std::fs::write(&path, bytes)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("write attachment: {e}")))?;

    let attachment = SpecAttachment {
        id,
        spec_id: spec_id.to_string(),
        filename: safe_name,
        mime_type: mime.to_string(),
        size_bytes: bytes.len() as i64,
        created_at: chrono::Utc::now().to_rfc3339(),
        stored_path: path.to_string_lossy().into_owned(),
    };

    let inserted = conn.execute(
        "INSERT INTO spec_attachments (id, spec_id, filename, mime_type, size_bytes, stored_path, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            attachment.id,
            attachment.spec_id,
            attachment.filename,
            attachment.mime_type,
            attachment.size_bytes,
            attachment.stored_path,
            attachment.created_at
        ],
    );
    if let Err(e) = inserted {
        let _ = std::fs::remove_file(&path);
        return Err(e.into());
    }
    Ok(attachment)
}

/// Lists a spec's attachments, oldest first.
pub fn list_attachments(
    conn: &Connection,
    spec_id: &str,
) -> Result<Vec<SpecAttachment>, AppError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {ATTACHMENT_COLUMNS} FROM spec_attachments WHERE spec_id = ?1 ORDER BY created_at, rowid"
    ))?;
    let rows = stmt
        .query_map(params![spec_id], row_to_attachment)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Removes the file and the row. `NotFound` if the attachment is absent.
pub fn delete_attachment(
    conn: &Connection,
    spec_id: &str,
    attachment_id: &str,
) -> Result<(), AppError> {
    let stored_path: String = conn
        .query_row(
            "SELECT stored_path FROM spec_attachments WHERE id = ?1 AND spec_id = ?2",
            params![attachment_id, spec_id],
            |r| r.get(0),
        )
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => {
                AppError::NotFound(format!("Attachment not found: {attachment_id}"))
            }
            other => other.into(),
        })?;
    conn.execute(
        "DELETE FROM spec_attachments WHERE id = ?1 AND spec_id = ?2",
        params![attachment_id, spec_id],
    )?;
    if let Err(e) = std::fs::remove_file(&stored_path) {
        if e.kind() != std::io::ErrorKind::NotFound {
            warn!(path = %stored_path, error = %e, "Failed to remove attachment file");
        }
    }
    Ok(())
}

/// Removes every attachment file of a spec. Ok if the directory is missing.
pub fn remove_spec_dir(base_dir: &Path, spec_id: &str) -> std::io::Result<()> {
    match std::fs::remove_dir_all(base_dir.join(spec_id)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Removes the attachment directories of specs that were deleted in bulk
/// (their rows are already gone). Best effort: a directory that cannot be
/// removed is logged and skipped; a missing one is not an error. Nothing
/// else under `base_dir` is touched.
pub fn remove_spec_dirs(base_dir: &Path, spec_ids: &[String]) {
    for spec_id in spec_ids {
        if let Err(e) = remove_spec_dir(base_dir, spec_id) {
            warn!(spec_id = %spec_id, error = %e, "Failed to remove spec attachments directory");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::spec::CreateSpecInput;
    use crate::services::spec_service;
    use std::path::PathBuf;

    fn fixture() -> (Connection, PathBuf, String) {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        crate::db::migrations::run_migrations(&conn).unwrap();
        conn.execute(
            "INSERT INTO repositories (id, name, url) VALUES ('repo-1', 'Repo', 'file:///repo')",
            [],
        )
        .unwrap();
        let spec = spec_service::create_spec(
            &conn,
            &CreateSpecInput {
                repository_id: "repo-1".into(),
                user_input: "x".into(),
                title: None,
                agent_type: None,
                agent_model: None,
                agent_effort: None,
            },
        )
        .unwrap();
        let base = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        (conn, base, spec.id)
    }

    #[test]
    fn rejects_path_traversal_and_keeps_basename() {
        let (name, mime) = validate_attachment("../../evil.md", 10).unwrap();
        assert_eq!(name, "evil.md");
        assert_eq!(mime, "text/markdown");
        let (name, _) = validate_attachment("C:\\x\\y\\pic.PNG", 10).unwrap();
        assert_eq!(name, "pic.PNG");
        assert!(validate_attachment("..", 10).is_err());
        assert!(validate_attachment("a/", 10).is_err());
    }

    #[test]
    fn rejects_disallowed_extension() {
        assert!(validate_attachment("run.exe", 10).is_err());
        assert!(validate_attachment("noext", 10).is_err());
    }

    #[test]
    fn rejects_files_over_10_mb() {
        assert!(validate_attachment("a.png", MAX_ATTACHMENT_BYTES + 1).is_err());
        assert!(validate_attachment("a.png", MAX_ATTACHMENT_BYTES).is_ok());
    }

    #[test]
    fn saves_lists_and_deletes_inside_the_spec_dir() {
        let (conn, base, spec_id) = fixture();
        let att = save_attachment(&conn, &base, &spec_id, "../notes.md", b"hello").unwrap();
        let path = std::path::Path::new(&att.stored_path);
        assert!(path.starts_with(base.join(&spec_id)));
        assert_eq!(std::fs::read(path).unwrap(), b"hello");
        assert_eq!(list_attachments(&conn, &spec_id).unwrap().len(), 1);
        delete_attachment(&conn, &spec_id, &att.id).unwrap();
        assert!(!path.exists());
        assert!(list_attachments(&conn, &spec_id).unwrap().is_empty());
        assert!(matches!(
            delete_attachment(&conn, &spec_id, &att.id),
            Err(AppError::NotFound(_))
        ));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn remove_spec_dir_deletes_files_and_tolerates_missing_dir() {
        let (conn, base, spec_id) = fixture();
        save_attachment(&conn, &base, &spec_id, "a.txt", b"x").unwrap();
        remove_spec_dir(&base, &spec_id).unwrap();
        assert!(!base.join(&spec_id).exists());
        remove_spec_dir(&base, &spec_id).unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn remove_spec_dirs_deletes_only_the_given_specs_dirs() {
        let (conn, base, spec_id) = fixture();
        save_attachment(&conn, &base, &spec_id, "a.txt", b"x").unwrap();
        let kept = base.join("unrelated-spec");
        std::fs::create_dir_all(&kept).unwrap();
        std::fs::write(kept.join("keep.md"), b"keep").unwrap();

        // A spec without attachments has no directory: not an error.
        remove_spec_dirs(&base, &[spec_id.clone(), "never-had-files".to_string()]);

        assert!(!base.join(&spec_id).exists());
        assert_eq!(std::fs::read(kept.join("keep.md")).unwrap(), b"keep");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn save_fails_for_unknown_spec() {
        let (conn, base, _) = fixture();
        assert!(save_attachment(&conn, &base, "nope", "a.txt", b"x").is_err());
        assert!(!base.exists());
    }

    #[test]
    fn invalid_upload_writes_nothing() {
        let (conn, base, spec_id) = fixture();
        assert!(save_attachment(&conn, &base, &spec_id, "run.exe", b"x").is_err());
        assert!(!base.exists());
    }

    #[test]
    fn stored_path_is_not_serialized() {
        let (conn, base, spec_id) = fixture();
        let att = save_attachment(&conn, &base, &spec_id, "a.txt", b"x").unwrap();
        let json = serde_json::to_value(&att).unwrap();
        assert!(json.get("stored_path").is_none() && json.get("storedPath").is_none());
        let _ = std::fs::remove_dir_all(&base);
    }
}
