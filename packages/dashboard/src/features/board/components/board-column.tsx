'use client'

import { useDroppable } from '@dnd-kit/core'
import { Plus } from 'lucide-react'
import { Button } from '@/components/ui/button'
import { ScrollArea } from '@/components/ui/scroll-area'
import { cn } from '@/lib/utils'
import type { Task } from '@/features/tasks/types'
import { isChainTask } from '@/features/tasks/utils/spec-chain'
import type { BoardColumnConfig } from '../types'
import { BoardCard } from './board-card'
import { SpecMasterCard } from './spec-master-card'
import { useTaskUIStore } from '@/features/tasks/stores/task-ui-store'

interface BoardColumnProps {
  config: BoardColumnConfig
  tasks: Task[]
  /** Ordered `spec_task` commits per `spec_id` for rendering Option 3 Spec master cards. */
  specTasksBySpecId?: Record<string, Task[]>
}

/**
 * Column component for the Kanban board.
 * Displays a header with title and task count, followed by a scrollable list of cards.
 * Acts as a drop target for draggable task cards.
 */
export function BoardColumn({ config, tasks, specTasksBySpecId }: BoardColumnProps) {
  const { id, title, color, bgColor, borderColor } = config
  const count = tasks.length
  const openCreateModal = useTaskUIStore((state) => state.openCreateModal)

  const { setNodeRef, isOver } = useDroppable({ id })

  return (
    <div
      ref={setNodeRef}
      className={cn(
        'flex h-full min-w-[280px] max-w-[320px] flex-col rounded-lg border',
        'transition-[box-shadow,background-color] duration-200',
        borderColor,
        bgColor,
        isOver && id === 'inProgress' && 'ring-2 ring-blue-500 bg-blue-500/5',
      )}
    >
      {/* Column Header */}
      <div className="flex items-center justify-between px-3 py-2.5 border-b border-inherit">
        <div className="flex items-center gap-2">
          <h3 className={cn('text-sm font-semibold', color)}>{title}</h3>
          <span
            className={cn(
              'inline-flex h-5 min-w-5 items-center justify-center rounded-full px-1.5 text-xs font-medium',
              color,
              'bg-background/80'
            )}
          >
            {count}
          </span>
        </div>
        {id === 'todo' && (
          <Button
            variant="ghost"
            size="icon"
            className="h-6 w-6"
            onClick={openCreateModal}
            aria-label="Add new task"
          >
            <Plus className="h-4 w-4" />
          </Button>
        )}
      </div>

      {/* Column Content */}
      <ScrollArea className="flex-1 p-2 [&_[data-slot=scroll-area-viewport]>div]:!block">
        <div className="space-y-2 pb-2 min-w-0">
          {tasks.length === 0 ? (
            <div className="flex h-20 items-center justify-center rounded-md border border-dashed border-muted-foreground/25">
              <p className="text-xs text-muted-foreground">No tasks</p>
            </div>
          ) : (
            tasks.map((task) =>
              isChainTask(task) && task.spec_id ? (
                <SpecMasterCard
                  key={task.id}
                  task={task}
                  specTasks={
                    specTasksBySpecId?.[task.spec_id] ?? (task.kind === 'spec_task' ? [task] : [])
                  }
                />
              ) : (
                <BoardCard key={task.id} task={task} />
              ),
            )
          )}
        </div>
      </ScrollArea>
    </div>
  )
}

/**
 * Skeleton loader for board column
 */
export function BoardColumnSkeleton() {
  return (
    <div className="flex h-full min-w-[280px] max-w-[320px] flex-col rounded-lg border bg-muted/30 animate-pulse">
      {/* Header skeleton */}
      <div className="flex items-center justify-between px-3 py-2.5 border-b">
        <div className="flex items-center gap-2">
          <div className="h-4 w-20 rounded bg-muted" />
          <div className="h-5 w-5 rounded-full bg-muted" />
        </div>
      </div>

      {/* Content skeleton */}
      <div className="flex-1 p-2 space-y-2">
        <div className="h-24 rounded-lg bg-muted" />
        <div className="h-24 rounded-lg bg-muted" />
        <div className="h-24 rounded-lg bg-muted" />
      </div>
    </div>
  )
}
