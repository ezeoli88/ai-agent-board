import type { Task, TaskStatus } from '@/features/tasks/types'
import type {
  BriefCategory,
  BriefState,
  CategoryState,
  GeneratedTask,
  Spec,
  Validation,
} from '@/features/specs/types'

let taskCounter = 0

/**
 * Creates a mock Task object with sensible defaults.
 * Override any field via the `overrides` parameter.
 */
export function createMockTask(overrides: Partial<Task> & { status?: TaskStatus } = {}): Task {
  taskCounter++
  return {
    id: `task-${taskCounter}`,
    title: `Test Task ${taskCounter}`,
    description: 'Test description',
    user_input: 'Test input',
    status: 'draft',
    repository_id: 'repo-1',
    created_at: new Date().toISOString(),
    updated_at: new Date().toISOString(),
    pr_url: null,
    pr_number: null,
    branch_name: null,
    agent_type: 'claude-code',
    agent_model: null,
    spec: null,
    plan: null,
    context_files: [],
    target_branch: 'main',
    repo_url: '',
    kind: 'standard',
    touches: [],
    extra_files: [],
    adversarial_review: null,
    ...overrides,
  } as Task
}

/** A task of a spec's chain (kind 'spec_task'); override `kind: 'spec_pr'` for the PR card. */
export function createMockChainTask(overrides: Partial<Task> & { status?: TaskStatus } = {}): Task {
  return createMockTask({
    kind: 'spec_task',
    spec_id: 'spec-1',
    spec_order: 1,
    commit_sha: null,
    verification: null,
    run_note: null,
    base_commit: null,
    ...overrides,
  })
}

/**
 * Creates a mock Spec with sensible defaults (stage 'refine', no brief).
 * Override any field via `overrides`.
 */
export function createMockSpec(overrides: Partial<Spec> = {}): Spec {
  return {
    id: 'spec-1',
    repository_id: 'repo-1',
    title: 'Test Spec',
    user_input: 'Test spec input',
    draft_spec: null,
    final_spec: null,
    agent_type: 'claude-code',
    agent_model: null,
    agent_effort: null,
    status: 'draft',
    stage: 'refine',
    brief: null,
    brief_state: null,
    brief_confirmed_at: null,
    refine_messages: [],
    generated_tasks: [],
    generate_messages: [],
    validation: null,
    validation_override: null,
    task_id: null,
    branch_name: null,
    base_branch: null,
    base_commit: null,
    pr_task_id: null,
    created_at: '2026-12-11T09:00:00Z',
    updated_at: '2026-12-11T09:00:00Z',
    ...overrides,
  }
}

/**
 * A brief state with every category `clear` and no security findings.
 * Override single categories via `categories`.
 */
export function createBriefState(
  categories: Partial<Record<BriefCategory, CategoryState>> = {},
): BriefState {
  return {
    categories: {
      problem: 'clear',
      user: 'clear',
      done_criteria: 'clear',
      out_of_scope: 'clear',
      constraints: 'clear',
      ui_flow: 'clear',
      ...categories,
    },
    security_findings: [],
  }
}

/** A generated task with sensible defaults. Override any field via `overrides`. */
export function createMockGeneratedTask(overrides: Partial<GeneratedTask> = {}): GeneratedTask {
  return {
    id: 'T001',
    title: 'Add the thing',
    description: 'Implement the thing.',
    user_story: 'US-1',
    touches: ['src/thing.ts'],
    ...overrides,
  }
}

/** A fresh validation (iteration 1, 100% coverage, no gaps). Override via `overrides`. */
export function createMockValidation(overrides: Partial<Validation> = {}): Validation {
  return {
    iteration: 1,
    coverage: 100,
    gaps: [],
    covered: ['US-1'],
    created_at: '2026-12-11T09:00:00Z',
    stale: false,
    ...overrides,
  }
}

export function resetTaskCounter() {
  taskCounter = 0
}

/**
 * Pre-built task fixtures for common statuses.
 * Useful for tests that need specific task states without calling createMockTask repeatedly.
 */
export const TASK_FIXTURES = {
  draft: createMockTask({ status: 'draft' }),
  coding: createMockTask({ status: 'coding' }),
  review: createMockTask({ status: 'review', pr_url: 'https://github.com/org/repo/pull/1' }),
  done: createMockTask({ status: 'done', pr_url: 'https://github.com/org/repo/pull/1' }),
  failed: createMockTask({ status: 'failed' }),
  canceled: createMockTask({ status: 'canceled' }),
  merge_conflicts: createMockTask({ status: 'merge_conflicts' }),
  awaiting_review: createMockTask({ status: 'awaiting_review' }),
  refining: createMockTask({ status: 'refining' }),
  pr_created: createMockTask({ status: 'pr_created', pr_url: 'https://github.com/org/repo/pull/2' }),
}
