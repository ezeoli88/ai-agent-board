'use client'

import { useId } from 'react'
import { cn } from '@/lib/utils'
import { useSpecs } from '@/features/specs/hooks/use-specs'
import { areChecksCanceled, isCancelMessage } from '../utils/cancellation'
import { parseConflictFiles } from '../utils/conflict-files'
import {
  areChecksRunning,
  isAdversarialReviewRunning,
  isMergeRunning,
  isVerificationStale,
  shortSha,
  staleChecksText,
} from '../utils/spec-chain'
import type { Task } from '../types'

interface SpecTaskInfoProps {
  task: Task
}

/** Extra detail for the cards of a spec chain; renders nothing for a standard task. */
export function SpecTaskInfo({ task }: SpecTaskInfoProps) {
  if (task.kind === 'spec_task') return <SpecTaskDetails task={task} />
  if (task.kind === 'spec_pr') return <SpecPrDetails task={task} />
  return null
}

function SpecTaskDetails({ task }: SpecTaskInfoProps) {
  return (
    <div className="space-y-2 text-sm">
      {task.commit_sha && (
        <p>
          <span className="text-muted-foreground">Commit </span>
          <code className="font-mono">{shortSha(task.commit_sha)}</code>
        </p>
      )}
      {task.touches.length > 0 && (
        <ul aria-label="Files this task touches" className="space-y-0.5 font-mono text-xs">
          {task.touches.map((file) => (
            <li key={file} className="break-all">
              {file}
            </li>
          ))}
        </ul>
      )}
      {task.extra_files.length > 0 && (
        <p className="break-all text-muted-foreground">Also changed: {task.extra_files.join(', ')}</p>
      )}
    </div>
  )
}

function SpecPrDetails({ task }: SpecTaskInfoProps) {
  const { data: specs } = useSpecs({ repository_id: task.repository_id ?? undefined })
  const spec = specs?.find((s) => s.id === task.spec_id)
  const verification = task.verification
  const isStale = isVerificationStale(task)
  // Only a card in review can run its checks again; on any other, an old result is just information
  const needsChecks = isStale && task.status === 'awaiting_review'

  return (
    <div className="space-y-3 text-sm">
      {spec?.branch_name && (
        <p>
          Branch {spec.branch_name} · {spec.generated_tasks.length} tasks
        </p>
      )}
      {(task.status === 'merge_conflicts' || isMergeRunning(task)) && <PrConflicts task={task} />}
      {task.status === 'awaiting_review' && task.error && <LastActionError reason={task.error} />}
      {areChecksRunning(task) && (
        <p role="status" className="text-muted-foreground">
          Running the checks...
        </p>
      )}
      {isAdversarialReviewRunning(task) && (
        <p role="status" className="text-muted-foreground">
          Running adversarial review...
        </p>
      )}
      {verification && (
        <section
          aria-label="Verification"
          className={cn('space-y-1.5 rounded-md border p-3', needsChecks && 'border-amber-500/40')}
        >
          {needsChecks && <p className="font-medium">Checks out of date</p>}
          {isStale && (
            <p>
              {staleChecksText(verification)}
              {needsChecks && ' Click Run checks again to check the branch as it is now.'}
            </p>
          )}
          <p className={isStale ? 'text-muted-foreground' : 'font-medium'}>
            {isStale ? 'Earlier result' : 'Verification'}:{' '}
            {areChecksCanceled(verification.notes)
              ? 'canceled'
              : `${verification.result} · Tests: ${verification.tests}`}
          </p>
          {verification.notes && <p className="whitespace-pre-wrap text-muted-foreground">{verification.notes}</p>}
          {verification.dirty_files.length > 0 && (
            <ul aria-label="Uncommitted files" className="space-y-0.5 font-mono text-xs">
              {verification.dirty_files.map((file) => (
                <li key={file} className="break-all">
                  {file}
                </li>
              ))}
            </ul>
          )}
        </section>
      )}
    </div>
  )
}

/**
 * Why the last thing asked of the spec PR (its PR, changes) did not finish: it failed, was
 * interrupted or was canceled, which is not a problem. The next action clears it.
 */
function LastActionError({ reason }: { reason: string }) {
  const titleId = useId()
  const isCanceled = isCancelMessage(reason)

  return (
    <section
      aria-labelledby={titleId}
      className={cn('space-y-1.5 rounded-md border p-3', !isCanceled && 'border-red-500/40')}
    >
      <h3 id={titleId} className="font-medium">
        {isCanceled ? 'Last action was canceled' : 'Last action did not finish'}
      </h3>
      <p className="whitespace-pre-wrap break-words">{reason}</p>
    </section>
  )
}

/**
 * Files of the spec PR that conflict with its base branch, and how to resolve them. Its `error`
 * is either why the last step failed or just where the merge is, so it shows as plain text.
 */
function PrConflicts({ task }: SpecTaskInfoProps) {
  const titleId = useId()
  const files = parseConflictFiles(task.conflict_files)
  const base = task.target_branch || 'main'

  return (
    <section aria-labelledby={titleId} className="space-y-2 break-words rounded-md border border-amber-500/40 p-3">
      <h3 id={titleId} className="font-medium">
        Conflicts with {base}
      </h3>
      {task.error && (
        <p className="max-h-40 overflow-y-auto whitespace-pre-wrap break-words">{task.error}</p>
      )}
      {files.length > 0 && (
        <ul aria-label="Files with conflicts" className="max-h-40 space-y-0.5 overflow-y-auto font-mono text-xs">
          {files.map((file) => (
            <li key={file} className="break-all">
              {file}
            </li>
          ))}
        </ul>
      )}
      <ol className="list-decimal space-y-1 pl-5">
        <li>
          <span className="font-medium">Resolve in VS Code</span> starts merging {base} in your checkout and opens it.
        </li>
        <li>
          Fix the files and save them. Stage the ones that are binary or deleted on one side, and any other file you
          change. You can also commit the merge in VS Code.
        </li>
        <li>
          <span className="font-medium">Conflicts resolved</span> commits the merge and creates the PR.
        </li>
      </ol>
      <p className="text-muted-foreground">
        To ask for changes in the chat instead, click Back to review before starting the merge. Once started, your
        checkout stays in the middle of it until step 3: to give it up, run{' '}
        <code className="font-mono text-xs">git merge --abort</code> there, then click Back to review.
      </p>
    </section>
  )
}
