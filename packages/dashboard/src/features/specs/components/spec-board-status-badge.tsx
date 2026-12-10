import { Badge } from '@/components/ui/badge'
import type { SpecBoardStatus, SpecResultState } from '../types/board'

const BOARD_STATUS_LABELS: Record<SpecBoardStatus, string> = {
  draft: 'Draft',
  ready: 'Ready',
  result: 'Result',
}

const STATUS_VARIANT_MAP: Record<
  SpecBoardStatus,
  'default' | 'secondary' | 'destructive' | 'success' | 'outline'
> = {
  draft: 'secondary',
  ready: 'success',
  result: 'default',
}

interface SpecBoardStatusBadgeProps {
  status: SpecBoardStatus
  className?: string
}

export function SpecBoardStatusBadge({ status, className }: SpecBoardStatusBadgeProps) {
  const label = BOARD_STATUS_LABELS[status]
  const variant = STATUS_VARIANT_MAP[status]

  if (!label) {
    console.error(`SpecBoardStatusBadge: Unknown status "${status}"`)
    return (
      <Badge variant="secondary" className={className}>
        {status || 'Unknown'}
      </Badge>
    )
  }

  return (
    <Badge variant={variant} className={className}>
      {label}
    </Badge>
  )
}

const SPEC_RESULT_LABELS: Record<SpecResultState, string> = {
  sent: 'Sent to Board',
  in_progress: 'In Progress',
  in_review: 'In Review',
  implemented: 'Implemented',
  failed: 'Failed',
  canceled: 'Canceled',
  missing_task: 'Task Missing',
}

const RESULT_VARIANT_MAP: Record<SpecResultState, 'default' | 'secondary' | 'destructive' | 'success' | 'outline'> = {
  sent: 'secondary',
  in_progress: 'default',
  in_review: 'secondary',
  implemented: 'success',
  failed: 'destructive',
  canceled: 'secondary',
  missing_task: 'destructive',
}

interface SpecResultBadgeProps {
  state: SpecResultState
  className?: string
}

export function SpecResultBadge({ state, className }: SpecResultBadgeProps) {
  const label = SPEC_RESULT_LABELS[state]
  const variant = RESULT_VARIANT_MAP[state]

  let customClass = className || ''
  if (state === 'in_review') {
    customClass = `${customClass} bg-purple-500/10 text-purple-600 hover:bg-purple-500/20`.trim()
  }

  return (
    <Badge variant={variant} className={customClass}>
      {label}
    </Badge>
  )
}
