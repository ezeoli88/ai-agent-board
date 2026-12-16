# Spec Agent Implementation Plan

> **For agentic workers:** REQUIRED: Use superpowers:subagent-driven-development (if subagents available) or superpowers:executing-plans to implement this plan. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a Spec Agent feature that separates spec generation from code execution, with a new `specs` table, 10 API endpoints, and a kanban board UI.

**Architecture:** New `Spec` entity (separate table from tasks) with its own CRUD + agent lifecycle. Reuses existing `SSEEmitter`, `CLIAgentRunner`, and chat patterns. Frontend mirrors the task board pattern with 3 columns (Draft, Generating, Ready). `AgentService` extended via `AgentEntityContext` enum to dispatch completion logic for specs vs tasks.

**Tech Stack:** Rust (Axum, rusqlite), React 19, TanStack Router/Query, Zustand, Zod, shadcn/ui

**Spec:** `docs/superpowers/specs/2026-03-12-spec-agent-design.md`

---

## Chunk 1: Database & Shared Types

### Task 1: Migration 12 — Create `specs` table, add `spec_id` to tasks, rename `task_logs`

**Files:**
- Modify: `packages/server-rs/src/db/migrations.rs`

- [ ] **Step 1: Add Migration 12 to the migrations array**

In `migrations.rs`, add a new `Migration` entry after migration 11. This migration does three things:
1. Creates the `specs` table
2. Adds `spec_id` column to `tasks`
3. Recreates `task_logs` as `event_logs` (drops FK constraint, renames `task_id` → `entity_id`, adds `entity_type`)

```rust
Migration {
    version: 12,
    description: "Create specs table, add spec_id to tasks, rename task_logs to event_logs",
    sql: "
        -- 1. Create specs table
        CREATE TABLE IF NOT EXISTS specs (
            id TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            user_input TEXT NOT NULL,
            repository_id TEXT NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
            status TEXT NOT NULL DEFAULT 'draft',
            spec_content TEXT,
            agent_type TEXT,
            agent_model TEXT,
            task_id TEXT,
            error TEXT,
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            updated_at TEXT NOT NULL DEFAULT (datetime('now'))
        );
        CREATE INDEX IF NOT EXISTS idx_specs_repo ON specs(repository_id);
        CREATE INDEX IF NOT EXISTS idx_specs_status ON specs(status);

        -- 2. Add spec_id to tasks
        ALTER TABLE tasks ADD COLUMN spec_id TEXT REFERENCES specs(id) ON DELETE SET NULL;

        -- 3. Recreate task_logs as event_logs (drop FK, rename columns)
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
        CREATE INDEX IF NOT EXISTS idx_event_logs_timestamp ON event_logs(timestamp);
        CREATE INDEX IF NOT EXISTS idx_event_logs_type ON event_logs(event_type);
    ",
},
```

- [ ] **Step 2: Build to verify migration compiles**

Run: `cd packages/server-rs && cargo build 2>&1 | head -20`
Expected: Successful build (migration is just SQL strings, no Rust type changes yet)

- [ ] **Step 3: Commit**

```bash
git add packages/server-rs/src/db/migrations.rs
git commit -m "feat(db): add migration 12 — specs table, task.spec_id, event_logs rename"
```

---

### Task 2: Rename `task_logs` → `event_logs` references across Rust codebase

**Files:**
- Modify: `packages/server-rs/src/services/task_event_service.rs`
- Modify: `packages/server-rs/src/utils/sse_emitter.rs`
- Modify: `packages/server-rs/src/routes/data.rs`

- [ ] **Step 1: Update `task_event_service.rs`**

Rename all `task_logs` SQL references to `event_logs`, and `task_id` column references to `entity_id`. Update the `PersistEvent` struct field `task_id` → `entity_id`. Also add `entity_type` field:

```rust
pub struct PersistEvent {
    pub entity_id: String,
    pub entity_type: String,  // "task" or "spec"
    pub event: SSEEvent,
    pub timestamp: String,
}
```

In `insert_events()`: Change SQL from `INSERT INTO task_logs (id, task_id, ...)` to `INSERT INTO event_logs (id, entity_id, entity_type, ...)`. Add `entity_type` parameter binding.

In `get_events_for_task()`: Rename to `get_events_for_entity()`, change SQL from `SELECT ... FROM task_logs WHERE task_id = ?` to `SELECT ... FROM event_logs WHERE entity…30 chars truncated…pdate `sse_emitter.rs`**

Rename `PersistMsg.task_id` → `PersistMsg.entity_id`, add `entity_type: String` field. Update all code that creates `PersistMsg` to include `entity_type`. The `send_to_persist()` method needs an `entity_type` parameter. Update `emit()`, `emit_log()`, `emit_status()`, etc. to pass `entity_type` (default `"task"` for backward compatibility).

**Critical:** Also update `persist_loop()` (around lines 398-457 in sse_emitter.rs) — this function constructs `PersistEvent` from `PersistMsg` and maps `task_id` field. Rename the field mapping: `task_id: msg.task_id` → `entity_id: msg.entity_id`, and add `entity_type: msg.entity_type.clone()`. Also update `flush_buffer()` which batches events for insertion — ensure it passes `entity_type` to `insert_events()`.

- [ ] **Step 3: Update `routes/data.rs`**

This file has ~25 references to `task_logs`. Rename:
- Struct field: `task_logs` → `event_logs` in `ExportData` and `ImportData`
- Column whitelist key: `"task_logs"` → `"event_logs"`, column `"task_id"` → `"entity_id"`, add `"entity_type"`
- SQL queries: all `FROM task_logs` → `FROM event_logs`
- Import: accept both `task_logs` (legacy) and `event_logs` keys for backward compatibility. Example:

```rust
// In import handler, after parsing JSON:
let event_logs = data.get("event_logs")
    .or_else(|| data.get("task_logs"))  // backward compat for old exports
    .and_then(|v| v.as_array());
```

- [ ] **Step 4: Fix all remaining compilation errors**

Run: `cd packages/server-rs && cargo build 2>&1`

Search for any remaining `task_logs` or `PersistEvent { task_id` references and fix them. The compiler will guide you — follow every error until build succeeds.

- [ ] **Step 5: Commit**

```bash
git add packages/server-rs/src/services/task_event_service.rs packages/server-rs/src/utils/sse_emitter.rs packages/server-rs/src/routes/data.rs
git commit -m "refactor(db): rename task_logs to event_logs with entity_id/entity_type"
```

---

### Task 3: Spec model in Rust

**Files:**
- Create: `packages/server-rs/src/models/spec.rs`
- Modify: `packages/server-rs/src/models/mod.rs`

- [ ] **Step 1: Create `spec.rs` with Spec struct and types**

Follow the pattern from `models/task.rs`. Create:

```rust
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum SpecStatus {
    Draft,
    Generating,
    Ready,
    Failed,
    Cancelled,
}

impl std::fmt::Display for SpecStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Draft => write!(f, "draft"),
            Self::Generating => write!(f, "generating"),
            Self::Ready => write!(f, "ready"),
            Self::Failed => write!(f, "failed"),
            Self::Cancelled => write!(f, "cancelled"),
        }
    }
}

impl std::str::FromStr for SpecStatus {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "draft" => Ok(Self::Draft),
            "generating" => Ok(Self::Generating),
            "ready" => Ok(Self::Ready),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            _ => Err(format!("Unknown spec status: {}", s)),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Spec {
    pub id: String,
    pub title: String,
    pub user_input: String,
    pub repository_id: String,
    pub status: SpecStatus,
    pub spec_content: Option<String>,
    pub agent_type: Option<String>,
    pub agent_model: Option<String>,
    pub task_id: Option<String>,
    pub error: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Deserialize)]
pub struct CreateSpecInput {
    pub user_input: String,
    pub repository_id: String,
    pub title: Option<String>,
    pub agent_type: Option<String>,
    pub agent_model: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateSpecInput {
    pub title: Option<String>,
    pub spec_content: Option<String>,
    pub agent_type: Option<String>,
    pub agent_model: Option<String>,
}
```

- [ ] **Step 2: Export from `models/mod.rs`**

Add to `models/mod.rs`:
```rust
pub mod spec;
pub use spec::{CreateSpecInput, Spec, SpecStatus, UpdateSpecInput};
```

- [ ] **Step 3: Build to verify**

Run: `cd packages/server-rs && cargo build 2>&1 | head -20`
Expected: Successful build

- [ ] **Step 4: Commit**

```bash
git add packages/server-rs/src/models/spec.rs packages/server-rs/src/models/mod.rs
git commit -m "feat(models): add Spec struct, SpecStatus enum, and input types"
```

---

### Task 4: Add `spec_id` field to Task model

**Files:**
- Modify: `packages/server-rs/src/models/task.rs`
- Modify: `packages/server-rs/src/services/task_service.rs`



<!-- RECUPERACION PARCIAL (2026-12-10): el archivo original se perdio. Este contenido son las primeras ~258 lineas, tomadas de una lectura que hizo Codex el 2026-05-04 (salida cortada en ~10 KB). El resto del plan no se pudo recuperar. -->
