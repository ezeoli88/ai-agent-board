'use client'

import { useDraggable } from '@dnd-kit/core'
import { Loader2, MessageSquare, AlertCircle } from 'lucide-react'
import { cn } from '@/lib/utils'
import { formatRelativeTime, truncateText } from '@/lib/formatters'
import { StatusBadge } from '@/components/shared/status-badge'
import { useTaskUIStore } from '@/features/tasks/stores/task-ui-store'
import { areChecksCanceled } from '@/features/tasks/utils/cancellation'
import { isChainTask, isVerificationClean, isVerificationStale, shortSha } from '@/features/tasks/utils/spec-chain'
import { useSpecs } from '@/features/specs/hooks/use-specs'
import type { Task } from '@/features/tasks/types'

interface BoardCardProps {
  task: Task
  /** When true, renders as a drag overlay clone (no drag hooks attached) */
  isOverlay?: boolean
}

const SPEC_TITLE_MAX = 24

/** Tag of a spec task: spec title (truncated) and its position in the chain. */
function SpecTaskTag({ task }: { task: Task }) {
  const { data: specs } = useSpecs({ repository_id: task.repository_id ?? undefined })
  const spec = specs?.find((s) => s.id === task.spec_id)
  if (!spec) return null
  return (
    <span className="rounded bg-muted px-1.5 py-0.5 text-xs text-muted-foreground">
      {truncateText(spec.title, SPEC_TITLE_MAX)} · {task.spec_order ?? 0}/{spec.generated_tasks.length}
    </span>
  )
}

/**
 * Card component for displaying a task in the Kanban board.
 * Shows task ID, title, status badge, and relative time.
 * Clicking the card navigates to the task detail page.
 * Draft tasks are draggable to the "In Progress" column.
 */
export function BoardCard({ task, isOverlay }: BoardCardProps) {
  const openDrawer = useTaskUIStore((state) => state.openDrawer)
  const hasUnreadComments = useTaskUIStore((state) => state.hasUnreadComments(task.id))
  const unreadCount = useTaskUIStore((state) => state.getUnreadCount(task.id))

  // Only standard drafts are draggable: spec chain cards are started by the server.
  const isDraft = task.status === 'draft' && task.kind === 'standard'

  // useDraggable is always called (hook rules), but disabled for non-draft or overlay cards
  const { attributes, listeners, setNodeRef, isDragging } = useDraggable({
    id: task.id,
    data: { task },
    disabled: !isDraft || isOverlay === true,
  })

  // Statuses that show a spinner (agent is working)
  const isWorking = task.status === 'refining' || task.status === 'coding' || task.status === 'approved'

  // The spec PR's checks ran before its last commits: their result says nothing about them
  const checksAreStale = isVerificationStale(task)

  // Status that indicates error
  const isFailed = task.status === 'failed'

  const handleClick = () => {
    // Avoid opening drawer when finishing a drag gesture
    if (isDragging) return
    openDrawer(task.id)
  }

  const handleKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault()
      handleClick()
    }
  }

  return (
    <div
      ref={setNodeRef}
      role="button"
      tabIndex={0}
      onClick={handleClick}
      onKeyDown={handleKeyDown}
      {...listeners}
      {...attributes}
      className={cn(
        'group relative rounded-lg border bg-card p-3 shadow-sm',
        'transition-all duration-200 ease-out',
        'hover:border-accent hover:shadow-md hover:-translate-y-0.5',
        'focus:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2',
        isWorking && 'border-primary/50',
        isFailed && 'border-destructive/50',
        // Drag-specific styles
        isDraft && !isOverlay ? 'cursor-grab' : 'cursor-pointer',
        isDragging && !isOverlay && 'opacity-50',
        isOverlay && 'shadow-lg ring-2 ring-primary/50 cursor-grabbing',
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
          {truncateText(task.title, 80)}
        </h4>

        {/* Status and indicators row */}
        <div className="flex items-center gap-2">
          <StatusBadge status={task.status} className="text-xs" />

          {isWorking && (
            <Loader2 className="h-3 w-3 animate-spin text-primary" />
          )}

          {isFailed && (
            <AlertCircle className="h-3 w-3 text-destructive" />
          )}
        </div>

        {isChainTask(task) && (
          <div className="flex flex-wrap items-center gap-1.5">
            {task.kind === 'spec_task' && <SpecTaskTag task={task} />}
            {task.kind === 'spec_task' && task.status === 'done' && task.commit_sha && (
              <code className="font-mono text-xs text-muted-foreground">{shortSha(task.commit_sha)}</code>
            )}
            {task.kind === 'spec_pr' && (
              <span className="rounded bg-muted px-1.5 py-0.5 text-xs text-muted-foreground">Spec PR</span>
            )}
            {/* Only while they can be run again: a finished card would keep the tag forever */}
            {checksAreStale && task.status === 'awaiting_review' && (
              <span className="rounded bg-amber-500/10 px-1.5 py-0.5 text-xs font-medium text-amber-700 dark:text-amber-400">
                Checks out of date
              </span>
            )}
            {task.kind === 'spec_pr' && task.verification && !checksAreStale && !isVerificationClean(task.verification) && (
              areChecksCanceled(task.verification.notes) ? (
                <span className="rounded bg-muted px-1.5 py-0.5 text-xs text-muted-foreground">Checks canceled</span>
              ) : (
                <span className="rounded bg-destructive/10 px-1.5 py-0.5 text-xs font-medium text-destructive">
                  Checks failed
                </span>
              )
            )}
          </div>
        )}
      </div>

      {/* Footer: time and unread comments */}
      <div className="mt-3 flex items-center justify-between text-xs text-muted-foreground">
        <span>{formatRelativeTime(task.updated_at)}</span>

        {hasUnreadComments && (
          <span className="inline-flex items-center gap-1 text-blue-500 dark:text-blue-400">
            <MessageSquare className="h-3 w-3" />
            {unreadCount}
          </span>
        )}
      </div>
    </div>
  )
}
