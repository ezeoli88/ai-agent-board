'use client'

import { useMemo } from 'react'
import { useTasks } from '@/features/tasks/hooks/use-tasks'
import { isAdversarialReviewRunning, isChainTask } from '@/features/tasks/utils/spec-chain'
import type { Task } from '@/features/tasks/types'
import { BOARD_COLUMNS, STATUS_TO_COLUMN, type BoardState, type BoardColumnId } from '../types'

export interface UseBoardTasksOptions {
  repositoryId?: string
}

export interface UseBoardTasksResult {
  columns: BoardState
  /** Ordered `spec_task` commits belonging to each spec shown on the board. */
  specTasksBySpecId: Record<string, Task[]>
  isLoading: boolean
  isError: boolean
  error: Error | null
  totalTasks: number
  getColumnCount: (columnId: BoardColumnId) => number
}

/**
 * Picks the single representative card and target column for a spec's chain:
 * - Once the `spec_pr` card exists, it owns the spec's board column (and is the card opened).
 * - Before `spec_pr` exists, the chain sits as ONE master card in:
 *   `inProgress` (while coding or between commits), `failed` (when a step failed),
 *   `canceled` (when stopped/canceled), or `todo` (all steps still draft).
 * Individual `spec_task` commits never clutter `Done` before the spec branch is merged.
 */
function resolveSpecGroup(groupTasks: Task[]): {
  primary: Task
  columnId: BoardColumnId
  specTasks: Task[]
  latestUpdatedAt: number
} {
  const prTask = groupTasks.find((t) => t.kind === 'spec_pr')
  const specTasks = groupTasks
    .filter((t) => t.kind === 'spec_task')
    .sort((a, b) => (a.spec_order ?? 0) - (b.spec_order ?? 0))

  const latestUpdatedAt = groupTasks.reduce((max, t) => {
    const ts = new Date(t.updated_at).getTime()
    return Number.isNaN(ts) ? max : Math.max(max, ts)
  }, 0)

  if (prTask) {
    // Keep the spec in In Review while a read-only adversarial review runs
    const columnId: BoardColumnId = isAdversarialReviewRunning(prTask)
      ? 'inReview'
      : (STATUS_TO_COLUMN[prTask.status] ?? 'inReview')
    return {
      primary: prTask,
      columnId,
      specTasks,
      latestUpdatedAt,
    }
  }

  const coding = specTasks.find((t) => t.status === 'coding')
  if (coding) {
    return { primary: coding, columnId: 'inProgress', specTasks, latestUpdatedAt }
  }
  const failed = specTasks.find((t) => t.status === 'failed')
  if (failed) {
    return { primary: failed, columnId: 'failed', specTasks, latestUpdatedAt }
  }
  const canceled = specTasks.find((t) => t.status === 'canceled')
  if (canceled) {
    return { primary: canceled, columnId: 'canceled', specTasks, latestUpdatedAt }
  }
  const hasCommitted = specTasks.some((t) => t.status === 'done')
  if (hasCommitted) {
    const nextDraft = specTasks.find((t) => t.status === 'draft')
    const primary = nextDraft ?? specTasks[specTasks.length - 1] ?? groupTasks[0]
    return { primary, columnId: 'inProgress', specTasks, latestUpdatedAt }
  }

  const primary = specTasks[0] ?? groupTasks[0]
  return {
    primary,
    columnId: STATUS_TO_COLUMN[primary.status] ?? 'todo',
    specTasks,
    latestUpdatedAt,
  }
}

/**
 * Hook that groups tasks by board column based on their status.
 * Standard tasks appear individually; spec chain tasks (`spec_task` + `spec_pr`)
 * sharing a `spec_id` collapse into one master Spec card traversing the board.
 */
export function useBoardTasks(options: UseBoardTasksOptions = {}): UseBoardTasksResult {
  const { repositoryId } = options

  const { data: tasks, isLoading, isError, error } = useTasks(
    repositoryId ? { repository_id: repositoryId } : {}
  )

  const { columns, specTasksBySpecId } = useMemo<{
    columns: BoardState
    specTasksBySpecId: Record<string, Task[]>
  }>(() => {
    const result: BoardState = {
      todo: [],
      inProgress: [],
      inReview: [],
      done: [],
      failed: [],
      canceled: [],
    }
    const bySpec: Record<string, Task[]> = {}

    if (!tasks) return { columns: result, specTasksBySpecId: bySpec }

    const filteredTasks = repositoryId
      ? tasks.filter((task) => task.repository_id === repositoryId)
      : tasks

    const specGroups = new Map<string, Task[]>()
    const sortTimestamps = new Map<string, number>()

    filteredTasks.forEach((task) => {
      if (isChainTask(task) && task.spec_id) {
        const list = specGroups.get(task.spec_id)
        if (list) list.push(task)
        else specGroups.set(task.spec_id, [task])
        return
      }
      const columnId = STATUS_TO_COLUMN[task.status]
      if (columnId && result[columnId]) {
        result[columnId].push(task)
        sortTimestamps.set(task.id, new Date(task.updated_at).getTime())
      }
    })

    specGroups.forEach((groupTasks, specId) => {
      const { primary, columnId, specTasks, latestUpdatedAt } = resolveSpecGroup(groupTasks)
      bySpec[specId] = specTasks
      if (result[columnId]) {
        result[columnId].push(primary)
        sortTimestamps.set(primary.id, latestUpdatedAt)
      }
    })

    // Sort tasks within each column by latest updated_at (most recent first)
    Object.keys(result).forEach((key) => {
      const columnKey = key as BoardColumnId
      result[columnKey].sort((a, b) => {
        const dateA = sortTimestamps.get(a.id) ?? new Date(a.updated_at).getTime()
        const dateB = sortTimestamps.get(b.id) ?? new Date(b.updated_at).getTime()
        return dateB - dateA
      })
    })

    return { columns: result, specTasksBySpecId: bySpec }
  }, [tasks, repositoryId])

  const totalTasks = useMemo(() => {
    return (
      columns.todo.length +
      columns.inProgress.length +
      columns.inReview.length +
      columns.done.length +
      columns.failed.length +
      columns.canceled.length
    )
  }, [columns])

  const getColumnCount = (columnId: BoardColumnId): number => {
    return columns[columnId]?.length ?? 0
  }

  return {
    columns,
    specTasksBySpecId,
    isLoading,
    isError,
    error: error as Error | null,
    totalTasks,
    getColumnCount,
  }
}

/**
 * Get the column configuration by ID
 */
export function getColumnConfig(columnId: BoardColumnId) {
  return BOARD_COLUMNS.find((col) => col.id === columnId)
}
