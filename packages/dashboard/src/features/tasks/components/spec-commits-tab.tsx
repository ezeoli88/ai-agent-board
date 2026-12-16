'use client'

import { Link } from '@tanstack/react-router'
import { FileCode, GitCommitHorizontal, ScrollText } from 'lucide-react'
import { Button } from '@/components/ui/button'
import { cn } from '@/lib/utils'
import { shortSha } from '../utils/spec-chain'
import type { Task } from '../types'

interface SpecCommitsTabProps {
  /** Currently opened task (`spec_pr` or one of its `spec_task`s). */
  currentTask: Task
  /** Ordered `spec_task` rows belonging to this spec. */
  specTasks: Task[]
  branchName?: string | null
  targetBranch?: string | null
  onOpenTaskLogs: (taskId: string) => void
}

/**
 * Lists every `spec_task` commit on a spec's branch inside the Spec Drawer.
 * Makes explicit that each completed task is a commit on the spec branch and
 * all of them merge together from the Spec PR card.
 */
export function SpecCommitsTab({
  currentTask,
  specTasks,
  branchName,
  targetBranch,
  onOpenTaskLogs,
}: SpecCommitsTabProps) {
  const committed = specTasks.filter((t) => t.status === 'done').length

  return (
    <div className="flex-1 overflow-y-auto p-4 space-y-3">
      <div className="rounded-md border bg-muted/40 p-3 text-xs text-muted-foreground leading-relaxed">
        <span className="font-medium text-foreground">Cómo se mergea este Spec: </span>
        cada paso abajo es un commit en{' '}
        <code className="font-mono text-foreground">{branchName ?? 'la rama del spec'}</code>. No se mergean
        por separado: al usar <strong className="text-foreground">Create PR</strong> o{' '}
        <strong className="text-foreground">Merge locally</strong> se integran los {committed} commits juntos
        en <code className="font-mono text-foreground">{targetBranch ?? 'main'}</code>.
      </div>

      {specTasks.length === 0 ? (
        <div className="rounded-md border border-dashed p-6 text-center text-sm text-muted-foreground">
          No hay commits registrados para este spec todavía.
        </div>
      ) : (
        <div className="space-y-2">
          {specTasks.map((step) => {
            const order = step.spec_order ?? 0
            const orderLabel = `T${String(order).padStart(3, '0')}`
            const isCommitted = step.status === 'done'
            const isCoding = step.status === 'coding'
            const isFailed = step.status === 'failed'
            const isCanceled = step.status === 'canceled'
            const isCurrent = step.id === currentTask.id

            return (
              <div
                key={step.id}
                className={cn(
                  'rounded-md border bg-card p-3 flex items-start justify-between gap-3',
                  isCurrent && 'border-primary/50',
                )}
              >
                <div className="min-w-0 flex-1 space-y-1">
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="font-mono text-xs text-muted-foreground">{orderLabel}</span>
                    {isCommitted ? (
                      <span className="inline-flex items-center gap-1 rounded bg-emerald-500/10 px-1.5 py-0.5 text-xs font-medium text-emerald-700 dark:text-emerald-400">
                        <GitCommitHorizontal className="h-3 w-3" aria-hidden />
                        Committed
                      </span>
                    ) : isCoding ? (
                      <span className="rounded bg-blue-500/10 px-1.5 py-0.5 text-xs font-medium text-blue-700 dark:text-blue-400">
                        Coding…
                      </span>
                    ) : isFailed ? (
                      <span className="rounded bg-destructive/10 px-1.5 py-0.5 text-xs font-medium text-destructive">
                        Failed
                      </span>
                    ) : isCanceled ? (
                      <span className="rounded bg-muted px-1.5 py-0.5 text-xs text-muted-foreground">
                        Canceled
                      </span>
                    ) : (
                      <span className="rounded bg-muted px-1.5 py-0.5 text-xs text-muted-foreground">
                        Pendiente
                      </span>
                    )}
                    {isCommitted && step.commit_sha && (
                      <code className="font-mono text-xs text-muted-foreground">
                        {shortSha(step.commit_sha)}
                      </code>
                    )}
                  </div>

                  <p className="text-sm font-medium leading-snug text-foreground">{step.title}</p>

                  {step.extra_files.length > 0 && (
                    <p className="text-xs text-muted-foreground break-all">
                      También cambió: {step.extra_files.join(', ')}
                    </p>
                  )}
                </div>

                <div className="flex shrink-0 items-center gap-1.5">
                  {isCommitted && (
                    <Button
                      size="sm"
                      variant="outline"
                      className="h-7 px-2 text-xs"
                      asChild
                    >
                      <Link to="/diff/$taskId" params={{ taskId: step.id }}>
                        <FileCode className="mr-1 h-3 w-3" aria-hidden />
                        Diff
                      </Link>
                    </Button>
                  )}
                  {!isCurrent && step.status !== 'draft' && (
                    <Button
                      type="button"
                      size="sm"
                      variant="ghost"
                      className="h-7 px-2 text-xs"
                      onClick={() => onOpenTaskLogs(step.id)}
                    >
                      <ScrollText className="mr-1 h-3 w-3" aria-hidden />
                      Logs
                    </Button>
                  )}
                </div>
              </div>
            )
          })}
        </div>
      )}
    </div>
  )
}
