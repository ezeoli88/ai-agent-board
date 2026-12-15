'use client'

import { useState } from 'react'
import { AlertTriangle, ExternalLink } from 'lucide-react'
import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from '@/components/ui/alert-dialog'
import { StatusBadge } from '@/components/shared/status-badge'
import { useTasks } from '@/features/tasks/hooks/use-tasks'
import { useTaskUIStore } from '@/features/tasks/stores/task-ui-store'
import type { Task } from '@/features/tasks/types'
import { areChecksCanceled } from '@/features/tasks/utils/cancellation'
import { areChecksRunning, isVerificationStale, staleChecksText } from '@/features/tasks/utils/spec-chain'
import { cn } from '@/lib/utils'
import { useCancelChain } from '../../hooks/use-spec-actions'
import type { Spec } from '../../types'
import { RetryChainDialog, chainTaskLabel } from './retry-chain-dialog'

interface ChainProgressProps {
  spec: Spec
}

/** Chain view of a sent spec: branch header, one row per task, the PR card and the failure actions. */
export function ChainProgress({ spec }: ChainProgressProps) {
  const { data: tasks, isLoading, isError } = useTasks({ spec_id: spec.id })
  const openTaskDrawer = useTaskUIStore((state) => state.openDrawer)
  const cancelChain = useCancelChain()
  const [retryOpen, setRetryOpen] = useState(false)
  const [cancelOpen, setCancelOpen] = useState(false)

  if (isLoading) return <p className="text-sm text-muted-foreground">Loading tasks…</p>
  if (isError) return <p className="text-sm text-destructive">Could not load the spec's tasks.</p>

  const chain = (tasks ?? []).filter((t) => t.kind === 'spec_task')
  const prTask = (tasks ?? []).find((t) => t.kind === 'spec_pr')

  // Design 7.7: a sent spec whose tasks vanished is reported, never guessed at.
  if (chain.length === 0) {
    return (
      <div role="alert" className="flex items-start gap-2 rounded-lg border border-amber-500/40 p-4 text-sm">
        <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0 text-amber-600 dark:text-amber-400" aria-hidden="true" />
        <p>Coding started for this spec, but its tasks are missing.</p>
      </div>
    )
  }

  const done = chain.filter((t) => t.status === 'done').length
  const running = spec.stage === 'sent' && spec.status === 'generating'
  const stopped = spec.stage === 'sent' && (spec.status === 'failed' || spec.status === 'cancelled')
  // The task the chain stopped on: the failed one, else the first unfinished one.
  const stoppedTask =
    chain.find((t) => t.status === 'failed') ?? chain.find((t) => t.status !== 'done') ?? chain[chain.length - 1]
  const stoppedLabel = chainTaskLabel(stoppedTask.spec_order)
  // Every task committed but the PR card was never made: the final checks failed to start, not a task.
  const stoppedHeading =
    spec.status === 'failed'
      ? done === chain.length && !prTask
        ? 'Final checks could not start'
        : `Task ${stoppedLabel} failed`
      : `Stopped at ${stoppedLabel}`

  const confirmCancel = () => {
    cancelChain.mutate(spec.id, {
      onSuccess: () => setCancelOpen(false),
      onError: (err) => {
        setCancelOpen(false)
        toast.error(err.message)
      },
    })
  }

  return (
    <div className="space-y-4">
      <header className="space-y-1">
        <p className="text-sm">
          Branch <code className="font-mono text-xs">{spec.branch_name}</code> from{' '}
          <code className="font-mono text-xs">{spec.base_branch}</code>
        </p>
        <p className="text-sm text-muted-foreground">
          {done} of {chain.length} tasks done
        </p>
      </header>

      {spec.stage === 'closed' && (
        <p className="text-sm text-muted-foreground">
          {spec.status === 'cancelled' ? 'This spec was cancelled.' : 'This spec is done.'}
        </p>
      )}

      {running && (
        <p role="status" className="text-sm text-muted-foreground">
          {prTask && areChecksRunning(prTask)
            ? "Running the final checks in your checkout. Don't edit this repo until they finish."
            : "Implementing in your checkout. Don't edit this repo until it finishes."}
        </p>
      )}

      {stopped && (
        // Red only for a failure: a cancelled spec is one the user stopped
        <div
          role={spec.status === 'failed' ? 'alert' : 'status'}
          className={cn(
            'space-y-3 rounded-lg border p-4 text-sm',
            spec.status === 'failed' ? 'border-destructive/40 bg-destructive/5' : 'bg-muted/50',
          )}
        >
          <p className="font-medium">{stoppedHeading}</p>
          {stoppedTask.error && <p className="break-words text-muted-foreground">{stoppedTask.error}</p>}
          <div className="flex flex-wrap gap-2">
            <Button type="button" size="sm" onClick={() => setRetryOpen(true)}>
              Retry
            </Button>
            <Button type="button" size="sm" variant="outline" onClick={() => setCancelOpen(true)}>
              Cancel remaining tasks
            </Button>
          </div>
        </div>
      )}

      <ul aria-label="Spec tasks" className="space-y-2">
        {chain.map((task) => (
          <ChainRow key={task.id} task={task} onOpen={openTaskDrawer} />
        ))}
        {prTask && (
          <li>
            <div className="flex items-center gap-2 rounded-lg border p-3">
              <button
                type="button"
                onClick={() => openTaskDrawer(prTask.id)}
                className="flex min-w-0 flex-1 items-center gap-2 text-left text-sm"
              >
                <span className="font-medium">Spec PR</span>
                <StatusBadge status={prTask.status} />
              </button>
              {prTask.pr_url && (
                <Button asChild type="button" size="sm" variant="outline">
                  <a href={prTask.pr_url} target="_blank" rel="noreferrer">
                    <ExternalLink className="h-4 w-4" aria-hidden="true" />
                    View PR
                  </a>
                </Button>
              )}
            </div>
          </li>
        )}
      </ul>

      {prTask && <VerificationProblems task={prTask} />}

      {stopped && (
        <>
          <RetryChainDialog
            specId={spec.id}
            order={stoppedTask.spec_order}
            open={retryOpen}
            onOpenChange={setRetryOpen}
          />
          <AlertDialog open={cancelOpen} onOpenChange={setCancelOpen}>
            <AlertDialogContent>
              <AlertDialogHeader>
                <AlertDialogTitle>Cancel the remaining tasks?</AlertDialogTitle>
                <AlertDialogDescription>
                  The commits already made stay on the branch; no PR is created.
                </AlertDialogDescription>
              </AlertDialogHeader>
              <AlertDialogFooter>
                <AlertDialogCancel>Keep</AlertDialogCancel>
                <AlertDialogAction
                  disabled={cancelChain.isPending}
                  onClick={(e) => {
                    e.preventDefault()
                    confirmCancel()
                  }}
                >
                  Cancel remaining tasks
                </AlertDialogAction>
              </AlertDialogFooter>
            </AlertDialogContent>
          </AlertDialog>
        </>
      )}
    </div>
  )
}

function ChainRow({ task, onOpen }: { task: Task; onOpen: (id: string) => void }) {
  return (
    <li>
      <button
        type="button"
        onClick={() => onOpen(task.id)}
        className="w-full space-y-1 rounded-lg border p-3 text-left text-sm hover:bg-accent/50"
      >
        <span className="flex items-center gap-2">
          <span className="min-w-0 flex-1 truncate font-medium">
            {chainTaskLabel(task.spec_order)} · {task.title}
          </span>
          <StatusBadge status={task.status} />
          {task.status === 'done' && task.commit_sha && (
            <code className="font-mono text-xs text-muted-foreground">{task.commit_sha.slice(0, 7)}</code>
          )}
        </span>
        {task.extra_files.length > 0 && (
          <span className="block break-all text-xs text-muted-foreground">
            Also changed: {task.extra_files.join(', ')}
          </span>
        )}
      </button>
    </li>
  )
}

/** Warns when the PR card's final checks did not come back clean, were canceled, or ran before its last commits. */
function VerificationProblems({ task }: { task: Task }) {
  const v = task.verification
  if (!v) return null
  const dirty = v.dirty_files ?? []
  const isStale = isVerificationStale(task)
  if (!isStale && v.result === 'done' && v.tests !== 'fail' && dirty.length === 0) return null
  // Only a card in review can run its checks again; on any other, an old result is just information
  if (isStale && task.status !== 'awaiting_review') {
    return (
      <p className="text-sm text-muted-foreground">
        {staleChecksText(v)} Earlier result: {v.result} · Tests: {v.tests}
      </p>
    )
  }
  return (
    <div role="alert" className="space-y-2 rounded-lg border border-amber-500/40 p-4 text-sm">
      <p className="flex items-center gap-2 font-medium">
        <AlertTriangle className="h-4 w-4 shrink-0 text-amber-600 dark:text-amber-400" aria-hidden="true" />
        {isStale
          ? 'Final checks are out of date'
          : areChecksCanceled(v.notes)
            ? 'Final checks were canceled'
            : 'Final checks reported problems'}
      </p>
      {isStale && (
        <>
          <p>{staleChecksText(v)} To run them again, open the Spec PR card.</p>
          <p className="text-muted-foreground">
            Earlier result: {v.result} · Tests: {v.tests}
          </p>
        </>
      )}
      {v.notes && <p className="break-words text-muted-foreground">{v.notes}</p>}
      {dirty.length > 0 && (
        <ul aria-label="Files left uncommitted" className="space-y-0.5 font-mono text-xs">
          {dirty.map((file) => (
            <li key={file} className="break-all">
              {file}
            </li>
          ))}
        </ul>
      )}
    </div>
  )
}
