'use client'

import { useState } from 'react'
import { ChevronDown } from 'lucide-react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '@/components/ui/collapsible'
import { cn } from '@/lib/utils'
import type { GeneratedTask } from '../../types'

interface GeneratedTaskListProps {
  tasks: GeneratedTask[]
}

/** The tasks the agent broke the spec into, each expandable to its details. */
export function GeneratedTaskList({ tasks }: GeneratedTaskListProps) {
  if (tasks.length === 0) {
    return <p className="text-sm text-muted-foreground">No tasks yet.</p>
  }
  return (
    <ol aria-label="Generated tasks" className="space-y-2">
      {tasks.map((task) => (
        <TaskRow key={task.id} task={task} />
      ))}
    </ol>
  )
}

function TaskRow({ task }: { task: GeneratedTask }) {
  const [open, setOpen] = useState(false)
  return (
    <li>
      <Collapsible open={open} onOpenChange={setOpen} className="rounded-lg border">
        <CollapsibleTrigger asChild>
          <Button type="button" variant="ghost" className="h-auto w-full justify-between gap-3 px-3 py-2">
            <span className="flex min-w-0 items-center gap-2">
              <span className="shrink-0 font-mono text-xs text-muted-foreground">{task.id}</span>
              <span className="truncate text-sm font-medium">{task.title}</span>
            </span>
            <span className="flex shrink-0 items-center gap-2">
              <Badge variant="secondary">{task.user_story ?? 'No story'}</Badge>
              <span className="text-xs text-muted-foreground">
                {task.touches.length} {task.touches.length === 1 ? 'file' : 'files'}
              </span>
              <ChevronDown
                className={cn('size-4 transition-transform motion-reduce:transition-none', open && 'rotate-180')}
                aria-hidden="true"
              />
            </span>
          </Button>
        </CollapsibleTrigger>
        <CollapsibleContent className="space-y-2 border-t px-3 py-2">
          <p className="whitespace-pre-wrap break-words text-sm">{task.description}</p>
          <ul className="flex flex-wrap gap-1">
            {/* An agent may list a path twice: the index keeps keys unique. */}
            {task.touches.map((path, i) => (
              <li key={`${i}-${path}`} className="max-w-full">
                <code className="rounded bg-muted px-1.5 py-0.5 text-xs break-words">{path}</code>
              </li>
            ))}
          </ul>
        </CollapsibleContent>
      </Collapsible>
    </li>
  )
}
