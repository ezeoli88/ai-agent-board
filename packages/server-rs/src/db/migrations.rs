use rusqlite::Connection;
use tracing::info;

use crate::error::AppError;

struct Migration {
    version: i64,
    description: &'static str,
    sql: &'static str,
}

/// Returns the current schema version from the database.
fn get_current_schema_version(conn: &Connection) -> Result<i64, AppError> {
    let version: i64 = conn
        .query_row(
            "SELECT version FROM schema_versions ORDER BY version DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);
    Ok(version)
}

/// Runs all pending database migrations.
/// Matches the exact same schema as the TypeScript server.
/// Specs that already produced a task predate the SDD flow: they are `sent`.
/// Also repeated verbatim at the end of migration 15's `sql`.
// Only read by the drift-guard test; the SQL itself must contain this text.
#[allow(dead_code)]
const MIGRATION_15_BACKFILL: &str = "UPDATE specs SET stage = 'sent' WHERE task_id IS NOT NULL;";

pub fn run_migrations(conn: &Connection) -> Result<(), AppError> {
    info!("Running database migrations");

    // Create schema_versions table if it doesn't exist
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_versions (
            version INTEGER PRIMARY KEY,
            applied_at TEXT DEFAULT CURRENT_TIMESTAMP
        )",
    )
    .map_err(AppError::Database)?;

    let current_version = get_current_schema_version(conn)?;
    info!(version = current_version, "Current schema version");

    let migrations = migrations();

    for migration in &migrations {
        if migration.version > current_version {
            info!(
                version = migration.version,
                description = migration.description,
                "Applying migration"
            );

            conn.execute_batch("BEGIN TRANSACTION")
                .map_err(AppError::Database)?;

            match conn.execute_batch(migration.sql) {
                Ok(()) => {
                    conn.execute(
                        "INSERT INTO schema_versions (version) VALUES (?1)",
                        [migration.version],
                    )
                    .map_err(AppError::Database)?;
                    conn.execute_batch("COMMIT").map_err(AppError::Database)?;
                    info!(version = migration.version, "Migration applied successfully");
                }
                Err(e) => {
                    let _ = conn.execute_batch("ROLLBACK");
                    return Err(AppError::Database(e));
                }
            }
        }
    }

    let final_version = get_current_schema_version(conn)?;
    info!(version = final_version, "Database migrations complete");
    Ok(())
}

/// Every migration, in order.
fn migrations() -> Vec<Migration> {
    vec![
        Migration {
            version: 1,
            description: "Create tasks table",
            sql: "
                CREATE TABLE IF NOT EXISTS tasks (
                    id TEXT PRIMARY KEY,
                    title TEXT NOT NULL,
                    description TEXT NOT NULL,
                    repo_url TEXT NOT NULL,
                    target_branch TEXT DEFAULT 'main',
                    context_files TEXT DEFAULT '[]',
                    build_command TEXT,

                    status TEXT DEFAULT 'backlog',
                    pr_url TEXT,
                    error TEXT,

                    created_at TEXT DEFAULT CURRENT_TIMESTAMP,
                    updated_at TEXT DEFAULT CURRENT_TIMESTAMP
                );

                CREATE INDEX IF NOT EXISTS idx_tasks_status ON tasks(status);
                CREATE INDEX IF NOT EXISTS idx_tasks_created_at ON tasks(created_at);
            ",
        },
        Migration {
            version: 2,
            description: "Create task_logs table",
            sql: "
                CREATE TABLE IF NOT EXISTS task_logs (
                    id TEXT PRIMARY KEY,
                    task_id TEXT NOT NULL,
                    timestamp TEXT DEFAULT CURRENT_TIMESTAMP,
                    level TEXT DEFAULT 'info',
                    message TEXT NOT NULL,
                    FOREIGN KEY (task_id) REFERENCES tasks(id) ON DELETE CASCADE
                );

                CREATE INDEX IF NOT EXISTS idx_task_logs_task_id ON task_logs(task_id);
                CREATE INDEX IF NOT EXISTS idx_task_logs_timestamp ON task_logs(timestamp);
            ",
        },
        Migration {
            version: 3,
            description: "Create repositories table",
            sql: "
                CREATE TABLE IF NOT EXISTS repositories (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    url TEXT NOT NULL UNIQUE,
                    default_branch TEXT DEFAULT 'main',
                    detected_stack TEXT,
                    conventions TEXT,
                    learned_patterns TEXT DEFAULT '[]',
                    created_at TEXT DEFAULT CURRENT_TIMESTAMP,
                    updated_at TEXT DEFAULT CURRENT_TIMESTAMP
                );

                CREATE INDEX IF NOT EXISTS idx_repositories_name ON repositories(name);
                CREATE INDEX IF NOT EXISTS idx_repositories_url ON repositories(url);
            ",
        },
        Migration {
            version: 4,
            description: "Add two-agent workflow columns to tasks table",
            sql: "
                ALTER TABLE tasks ADD COLUMN repository_id TEXT;
                ALTER TABLE tasks ADD COLUMN user_input TEXT;
                ALTER TABLE tasks ADD COLUMN generated_spec TEXT;
                ALTER TABLE tasks ADD COLUMN generated_spec_at TEXT;
                ALTER TABLE tasks ADD COLUMN final_spec TEXT;
                ALTER TABLE tasks ADD COLUMN spec_approved_at TEXT;
                ALTER TABLE tasks ADD COLUMN was_spec_edited INTEGER DEFAULT 0;
                ALTER TABLE tasks ADD COLUMN branch_name TEXT;
                ALTER TABLE tasks ADD COLUMN pr_number INTEGER;

                CREATE INDEX IF NOT EXISTS idx_tasks_repository_id ON tasks(repository_id);
            ",
        },
        Migration {
            version: 5,
            description: "Create user_secrets table for encrypted API keys and tokens",
            sql: "
                CREATE TABLE IF NOT EXISTS user_secrets (
                    id TEXT PRIMARY KEY,
                    key_type TEXT NOT NULL,
                    provider TEXT,
                    encrypted_value TEXT NOT NULL,
                    metadata TEXT,
                    created_at TEXT DEFAULT CURRENT_TIMESTAMP,
                    updated_at TEXT DEFAULT CURRENT_TIMESTAMP
                );

                CREATE UNIQUE INDEX IF NOT EXISTS idx_user_secrets_key_provider ON user_secrets(key_type, provider);
                CREATE INDEX IF NOT EXISTS idx_user_secrets_key_type ON user_secrets(key_type);
            ",
        },
        Migration {
            version: 6,
            description: "Create user_settings table for application configuration",
            sql: "
                CREATE TABLE IF NOT EXISTS user_settings (
                    key TEXT PRIMARY KEY,
                    value TEXT NOT NULL,
                    updated_at TEXT DEFAULT CURRENT_TIMESTAMP
                );
            ",
        },
        Migration {
            version: 7,
            description: "Add agent_type and agent_model columns to tasks table",
            sql: "
                ALTER TABLE tasks ADD COLUMN agent_type TEXT;
                ALTER TABLE tasks ADD COLUMN agent_model TEXT;
            ",
        },
        Migration {
            version: 8,
            description: "Add changes_data column to tasks table for persisted diffs",
            sql: "
                ALTER TABLE tasks ADD COLUMN changes_data TEXT;
            ",
        },
        Migration {
            version: 9,
            description: "Add conflict_files column to tasks table for merge conflict tracking",
            sql: "
                ALTER TABLE tasks ADD COLUMN conflict_files TEXT;
            ",
        },
        Migration {
            version: 10,
            description: "Add base_commit column to tasks table for scoped diffs",
            sql: "
                ALTER TABLE tasks ADD COLUMN base_commit TEXT;
            ",
        },
        Migration {
            version: 11,
            description: "Add event_type and event_data columns to task_logs for SSE persistence",
            sql: "
                ALTER TABLE task_logs ADD COLUMN event_type TEXT DEFAULT 'log';
                ALTER TABLE task_logs ADD COLUMN event_data TEXT;
                CREATE INDEX IF NOT EXISTS idx_task_logs_event_type ON task_logs(event_type);
            ",
        },
        Migration {
            version: 12,
            description: "Create specs table for Spec Agent feature",
            sql: "
                CREATE TABLE IF NOT EXISTS specs (
                    id TEXT PRIMARY KEY,
                    repository_id TEXT NOT NULL,
                    title TEXT NOT NULL,
                    user_input TEXT NOT NULL,
                    draft_spec TEXT,
                    final_spec TEXT,
                    agent_type TEXT,
                    agent_model TEXT,
                    status TEXT DEFAULT 'draft',
                    task_id TEXT,
                    created_at TEXT DEFAULT CURRENT_TIMESTAMP,
                    updated_at TEXT DEFAULT CURRENT_TIMESTAMP,
                    approved_at TEXT,
                    FOREIGN KEY (repository_id) REFERENCES repositories(id),
                    FOREIGN KEY (task_id) REFERENCES tasks(id)
                );

                CREATE INDEX IF NOT EXISTS idx_specs_repository_id ON specs(repository_id);
                CREATE INDEX IF NOT EXISTS idx_specs_status ON specs(status);
            ",
        },
        Migration {
            version: 13,
            description: "Add spec_id to tasks, rename task_logs to event_logs",
            sql: "
                ALTER TABLE tasks ADD COLUMN spec_id TEXT REFERENCES specs(id);

                CREATE TABLE IF NOT EXISTS event_logs (
                    id TEXT PRIMARY KEY,
                    entity_id TEXT NOT NULL,
                    entity_type TEXT NOT NULL DEFAULT 'task',
                    timestamp TEXT NOT NULL,
                    level TEXT NOT NULL DEFAULT 'info',
                    message TEXT NOT NULL DEFAULT '',
                    event_type TEXT DEFAULT 'log',
                    event_data TEXT
                );
                INSERT OR IGNORE INTO event_logs (id, entity_id, entity_type, timestamp, level, message, event_type, event_data)
                    SELECT id, task_id, 'task', timestamp, level, message, event_type, event_data FROM task_logs;
                DROP TABLE IF EXISTS task_logs;
                CREATE INDEX IF NOT EXISTS idx_event_logs_entity ON event_logs(entity_id);
                CREATE INDEX IF NOT EXISTS idx_event_logs_type ON event_logs(event_type);
            ",
        },
        Migration {
            version: 14,
            description: "Add agent_effort column to tasks and specs tables",
            sql: "
                ALTER TABLE tasks ADD COLUMN agent_effort TEXT;
                ALTER TABLE specs ADD COLUMN agent_effort TEXT;
            ",
        },
        Migration {
            version: 15,
            description: "SDD: spec stage, brief, refine messages, attachments",
            sql: "
                ALTER TABLE specs ADD COLUMN stage TEXT NOT NULL DEFAULT 'refine';
                ALTER TABLE specs ADD COLUMN brief TEXT;
                ALTER TABLE specs ADD COLUMN brief_state TEXT;
                ALTER TABLE specs ADD COLUMN brief_confirmed_at TEXT;
                ALTER TABLE specs ADD COLUMN refine_messages TEXT;

                CREATE TABLE IF NOT EXISTS spec_attachments (
                    id TEXT PRIMARY KEY,
                    spec_id TEXT NOT NULL REFERENCES specs(id) ON DELETE CASCADE,
                    filename TEXT NOT NULL,
                    mime_type TEXT NOT NULL,
                    size_bytes INTEGER NOT NULL,
                    stored_path TEXT NOT NULL,
                    created_at TEXT NOT NULL
                );
                CREATE INDEX IF NOT EXISTS idx_spec_attachments_spec ON spec_attachments(spec_id);

                UPDATE specs SET stage = 'sent' WHERE task_id IS NOT NULL;
            ",
        },
        Migration {
            version: 16,
            description: "SDD: generated tasks, generate chat, validation, override",
            sql: "
                ALTER TABLE specs ADD COLUMN generated_tasks TEXT;
                ALTER TABLE specs ADD COLUMN generate_messages TEXT;
                ALTER TABLE specs ADD COLUMN validation TEXT;
                ALTER TABLE specs ADD COLUMN validation_override TEXT;
            ",
        },
        Migration {
            version: 17,
            description: "SDD: implement chain",
            sql: "
                ALTER TABLE tasks ADD COLUMN kind TEXT NOT NULL DEFAULT 'standard';
                ALTER TABLE tasks ADD COLUMN spec_order INTEGER;
                ALTER TABLE tasks ADD COLUMN touches TEXT;
                ALTER TABLE tasks ADD COLUMN commit_sha TEXT;
                ALTER TABLE tasks ADD COLUMN extra_files TEXT;
                ALTER TABLE tasks ADD COLUMN verification TEXT;
                ALTER TABLE tasks ADD COLUMN run_note TEXT;

                ALTER TABLE specs ADD COLUMN branch_name TEXT;
                ALTER TABLE specs ADD COLUMN base_branch TEXT;
                ALTER TABLE specs ADD COLUMN base_commit TEXT;
                ALTER TABLE specs ADD COLUMN pr_task_id TEXT;
            ",
        },
        Migration {
            version: 18,
            description: "Add adversarial_review column to tasks table",
            sql: "
                ALTER TABLE tasks ADD COLUMN adversarial_review TEXT;
            ",
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column_names(conn: &Connection, table: &str) -> Vec<String> {
        let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})")).unwrap();
        stmt.query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    }

    #[test]
    fn migration_14_adds_agent_effort_columns() {
        let conn = Connection::open_in_memory().unwrap();
        run_migrations(&conn).unwrap();
        assert!(column_names(&conn, "tasks").contains(&"agent_effort".to_string()));
        assert!(column_names(&conn, "specs").contains(&"agent_effort".to_string()));
        let version = get_current_schema_version(&conn).unwrap();
        assert!(version >= 14);

        // Idempotent: re-running applies nothing new.
        run_migrations(&conn).unwrap();
        assert_eq!(get_current_schema_version(&conn).unwrap(), version);
    }

    #[test]
    fn migration_15_adds_sdd_columns_and_attachments_table() {
        let conn = Connection::open_in_memory().unwrap();
        run_migrations(&conn).unwrap();
        let cols = column_names(&conn, "specs");
        for c in ["stage", "brief", "brief_state", "brief_confirmed_at", "refine_messages"] {
            assert!(cols.contains(&c.to_string()), "missing specs.{c}");
        }
        let att = column_names(&conn, "spec_attachments");
        for c in ["id", "spec_id", "filename", "mime_type", "size_bytes", "stored_path", "created_at"] {
            assert!(att.contains(&c.to_string()), "missing spec_attachments.{c}");
        }
        assert!(get_current_schema_version(&conn).unwrap() >= 15);
    }

    #[test]
    fn migration_16_adds_generate_and_validate_columns() {
        let conn = Connection::open_in_memory().unwrap();
        run_migrations(&conn).unwrap();
        let cols = column_names(&conn, "specs");
        for c in ["generated_tasks", "generate_messages", "validation", "validation_override"] {
            assert!(cols.contains(&c.to_string()), "missing specs.{c}");
        }
        assert!(get_current_schema_version(&conn).unwrap() >= 16);
    }

    #[test]
    fn migration_17_adds_chain_columns_and_old_rows_read_as_standard() {
        use crate::services::task_service;

        // A phase-2 database: migrations up to 16 only.
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        // Apply 1..=16 through the same list the app uses.
        for m in migrations().into_iter().filter(|m| m.version <= 16) {
            conn.execute_batch(m.sql).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO repositories (id, name, url) VALUES ('r','R','file:///r');
             INSERT INTO specs (id, repository_id, title, user_input, status, created_at, updated_at)
             VALUES ('s1','r','t','u','ready','now','now');
             INSERT INTO tasks (id, title, description, repo_url, status, created_at, updated_at)
             VALUES ('old','T','D','u','done','now','now');",
        )
        .unwrap();

        for m in migrations().into_iter().filter(|m| m.version >= 17) {
            conn.execute_batch(m.sql).unwrap();
        }

        let tasks = column_names(&conn, "tasks");
        for c in ["kind", "spec_order", "touches", "commit_sha", "extra_files", "verification", "run_note", "adversarial_review"] {
            assert!(tasks.contains(&c.to_string()), "missing tasks.{c}");
        }
        let specs = column_names(&conn, "specs");
        for c in ["branch_name", "base_branch", "base_commit", "pr_task_id"] {
            assert!(specs.contains(&c.to_string()), "missing specs.{c}");
        }

        let old = task_service::get_task_by_id(&conn, "old").unwrap();
        assert_eq!(old.kind, crate::models::task::TaskKind::Standard);
        assert!(old.touches.is_empty());
        assert!(old.extra_files.is_empty());
        assert_eq!(old.spec_order, None);
        assert_eq!(old.verification, None);
        assert_eq!(old.adversarial_review, None);

        // The full run reaches 18.
        let full = Connection::open_in_memory().unwrap();
        run_migrations(&full).unwrap();
        assert!(get_current_schema_version(&full).unwrap() >= 18);
    }

    #[test]
    fn migration_15_puts_specs_with_a_task_in_sent() {
        let conn = Connection::open_in_memory().unwrap();
        run_migrations(&conn).unwrap();
        conn.execute_batch(
            "INSERT INTO repositories (id, name, url) VALUES ('r','R','file:///r');
             INSERT INTO specs (id, repository_id, title, user_input, status, task_id, created_at, updated_at)
             VALUES ('s1','r','t','u','ready',NULL,'now','now');
             UPDATE specs SET stage = 'refine';
             PRAGMA foreign_keys = OFF;
             UPDATE specs SET task_id = 'task-x' WHERE id = 's1';",
        )
        .unwrap();
        let m15 = migrations().into_iter().find(|m| m.version == 15).unwrap();
        assert!(
            m15.sql.contains(MIGRATION_15_BACKFILL),
            "migration 15 sql must embed MIGRATION_15_BACKFILL verbatim"
        );
        conn.execute_batch(MIGRATION_15_BACKFILL).unwrap();
        let stage: String = conn
            .query_row("SELECT stage FROM specs WHERE id='s1'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(stage, "sent");
    }
}
