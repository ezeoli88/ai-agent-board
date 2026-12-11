'use client'

import { cn } from '@/lib/utils'
import type { SpecLogEntry } from '../../hooks/use-spec-sse'

interface SpecRunLogProps {
  /** Stream entries, oldest first (the newest is last). */
  logs: SpecLogEntry[]
}

// A simple level-colored list instead of the task `LogEntry`: SpecLogEntry has
// `level: string` and `data: unknown`, which do not map onto the task
// LogEntry's `LogLevel` union and `Record` data without casts hiding mismatches.
function levelClass(level: string): string {
  switch (level) {
    case 'error':
      return 'text-destructive'
    case 'warn':
      return 'text-amber-600 dark:text-amber-400'
    case 'agent':
      return 'text-foreground'
    default:
      return 'text-muted-foreground'
  }
}

/** Live output of a generate/validate run: a scrollable, max-height list. */
export function SpecRunLog({ logs }: SpecRunLogProps) {
  if (logs.length === 0) {
    return (
      <p role="status" className="rounded-lg border p-3 text-sm text-muted-foreground">
        Waiting for the agent&apos;s first output…
      </p>
    )
  }
  return (
    <ol
      aria-label="Agent output"
      className="max-h-64 space-y-1 overflow-y-auto rounded-lg border bg-muted/30 p-3 font-mono text-xs"
    >
      {logs.map((entry) => (
        <li key={entry.id} className={cn('break-words whitespace-pre-wrap', levelClass(entry.level))}>
          {entry.message}
        </li>
      ))}
    </ol>
  )
}
