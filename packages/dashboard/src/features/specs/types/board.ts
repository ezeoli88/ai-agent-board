import type { Spec } from '@dash-agent/shared'
import type { Task, TaskStatus } from '@/features/tasks/types'

export type SpecBoardStatus = 'draft' | 'ready' | 'result'

export type SpecBoardColumnId = 'draft' | 'ready' | 'result'

export interface SpecBoardColumnConfig {
  id: SpecBoardColumnId
  title: string
  statuses: SpecBoardStatus[]
}

export const SPEC_BOARD_COLUMNS: SpecBoardColumnConfig[] = [
  {
    id: 'draft',
    title: 'Draft',
    statuses: ['draft'],
  },
  {
    id: 'ready',
    title: 'Ready',
    statuses: ['ready'],
  },
  {
    id: 'result',
    title: 'Result',
    statuses: ['result'],
  },
]

export type SpecResultState =
  | 'sent'
  | 'in_progress'
  | 'in_review'
  | 'implemented'
  | 'failed'
  | 'canceled'
  | 'missing_task'

export function deriveSpecBoardStatus(spec: Spec): SpecBoardStatus {
  if (spec.task_id) return 'result'
  if (spec.status === 'ready') return 'ready'
  return 'draft'
}

export function deriveSpecResultState(spec: Spec, task?: Task): SpecResultState | null {
  if (!spec.task_id) return null
  if (!task) return 'missing_task'

  switch (task.status) {
    case 'done':
      return 'implemented'

    case 'failed':
      return 'failed'

    case 'canceled':
      return 'canceled'

    case 'awaiting_review':
    case 'review':
    case 'plan_review':
    case 'changes_requested':
    case 'merge_conflicts':
    case 'pr_created':
      return 'in_review'

    case 'coding':
    case 'planning':
    case 'in_progress':
    case 'approved':
    case 'pending_approval':
    case 'refining':
      return 'in_progress'

    default:
      return 'sent'
  }
}

export function getSpecBoardColumnId(status: SpecBoardStatus): SpecBoardColumnId {
  const column = SPEC_BOARD_COLUMNS.find((col) => col.statuses.includes(status))
  return column?.id || 'draft'
}

export interface SpecWithBoardStatus extends Spec {
  boardStatus: SpecBoardStatus
  resultState?: SpecResultState | null
  linkedTask?: Task | null
  linkedTaskMissing?: boolean
}
