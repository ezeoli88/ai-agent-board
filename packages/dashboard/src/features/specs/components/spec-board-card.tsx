'use client'

import { Loader2, AlertCircle, Link as LinkIcon } from 'lucide-react'
import { cn } from '@/lib/utils'
import { formatRelativeTime, truncateText } from '@/lib/formatters'
import { useSpecUIStore } from '../stores/spec-ui-store'
import { useTaskUIStore } from '@/features/tasks/stores/task-ui-store'
import type { SpecWithBoardStatus } from '../types/board'
import { SpecBoardStatusBadge, SpecResultBadge } from './spec-board-status-badge'

interface SpecBoardCardProps {
  spec: SpecWithBoardStatus
}

export function SpecBoardCard({ spec }: SpecBoardCardProps) {
  const openSpecDrawer = useSpecUIStore((state) => state.openDrawer)
  const openTaskDrawer = useTaskUIStore((state) => state.openDrawer)

  const isWorking = spec.status === 'generating' || spec.resultState === 'in_progress'
  const isFailed = spec.status === 'failed' || spec.resultState === 'failed'
  const isDone = spec.resultState === 'implemented'

  const handleClick = () => {
    if (spec.boardStatus === 'result' && spec.linkedTask) {
      openTaskDrawer(spec.linkedTask.id)
    } else {
      openSpecDrawer(spec.id)
    }
  }

  const handleKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault()
      handleClick()
    }
  }

  return (
    <div
      role="button"
      tabIndex={0}
      onClick={handleClick}
      onKeyDown={handleKeyDown}
      className={cn(
        'group relative rounded-lg border bg-card p-3 shadow-sm',
        'transition-all duration-200 ease-out cursor-pointer',
        'hover:border-accent hover:shadow-md hover:-translate-y-0.5',
        'focus:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2',
        isWorking && 'border-primary/50',
        isFailed && 'border-destructive/50',
        isDone && 'border-green-500/50'
      )}
    >
      {/* Working indicator */}
      {isWorking && (
        <div className="absolute -top-1 -right-1 h-3 w-3">
          <span className="absolute inline-flex h-full w-full animate-ping rounded-full bg-primary/75 opacity-75" />
          <span className="relative inline-flex h-3 w-3 rounded-full bg-primary" />
        </div>
      )}

      {/* Task ID and Title */}
      <div className="space-y-1.5">
        <h4 className="text-sm font-medium leading-tight text-foreground group-hover:text-primary line-clamp-2">
          {truncateText(spec.user_input, 80) || 'Untitled Spec'}
        </h4>

        {/* Status and indicators row */}
        <div className="flex flex-wrap items-center gap-2">
          <SpecBoardStatusBadge status={spec.boardStatus} className="text-xs" />
          
          {spec.boardStatus === 'result' && spec.resultState && (
            <SpecResultBadge state={spec.resultState} className="text-xs" />
          )}

          {isWorking && (
            <Loader2 className="h-3 w-3 animate-spin text-primary" />
          )}

          {isFailed && (
            <AlertCircle className="h-3 w-3 text-destructive" />
          )}
        </div>
      </div>

      {/* Footer: time and task link */}
      <div className="mt-3 flex items-center justify-between text-xs text-muted-foreground">
        <span>{formatRelativeTime(spec.updated_at)}</span>

        {spec.task_id && (
          <div className="flex items-center gap-1 text-muted-foreground/80">
            <LinkIcon className="h-3 w-3" />
            <span>Task linked</span>
            {spec.linkedTaskMissing && (
              <AlertCircle className="h-3 w-3 text-warning ml-1" aria-label="Task not found" />
            )}
          </div>
        )}
      </div>
    </div>
  )
}

