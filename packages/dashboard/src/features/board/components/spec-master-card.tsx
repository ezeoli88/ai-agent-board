'use client'

import { useState } from 'react'
import {
  AlertCircle,
  CheckCircle2,
  ChevronRight,
  GitBranch,
  GitPullRequest,
  Loader2,
  MessageSquare,
  ShieldAlert,
  ShieldCheck,
} from 'lucide-react'
import { cn } from '@/lib/utils'
import { formatRelativeTime, truncateText } from '@/lib/formatters'
import { StatusBadge } from '@/components/shared/status-badge'
import { useTaskUIStore } from '@/features/tasks/stores/task-ui-store'
import { areChecksCanceled } from '@/features/tasks/utils/cancellation'
import {
  areChecksRunning,
  isAdversarialReviewRunning,
  isAdversarialReviewStale,
  isVerificationClean,
  isVerificationStale,
  openAdversarialIssuesCount,
  shortSha,
} from '@/features/tasks/utils/spec-chain'
import { useSpecs } from '@/features/specs/hooks/use-specs'
import type { Task } from '@/features/tasks/types'

interface SpecMasterCardProps {
  /** Representative card for this spec (`spec_pr` once created, else the active/failed/next `spec_task`). */
  task: Task
  /** Ordered `spec_task` rows representing each step/commit on the spec branch. */
  specTasks: Task[]
}

/**
 * Master board card for an entire Spec (Option 3).
 *
 * Replaces individual `spec_task` cards on the Kanban board with one prominent
 * delivery card that moves left-to-right (To Do → In Progress → In Review → Done)
 * and keeps the spec's commits collapsed inside by default.
 */
export function SpecMasterCard({ task, specTasks }: SpecMasterCardProps) {
  const openDrawer = useTaskUIStore((state) => state.openDrawer)
  const hasUnreadComments = useTaskUIStore((state) => state.hasUnreadComments(task.id))
  const unreadCount = useTaskUIStore((state) => state.getUnreadCount(task.id))
  const [commitsExpanded, setCommitsExpanded] = useState(false)

  const { data: specs } = useSpecs({ repository_id: task.repository_id ?? undefined })
  const spec = specs?.find((s) => s.id === task.spec_id)

  const isPrCard = task.kind === 'spec_pr'
  const totalCommits = Math.max(specTasks.length, spec?.generated_tasks.length ?? 0)
  const committedCount = specTasks.filter((t) => t.status === 'done').length
  const progressPct = totalCommits > 0 ? Math.round((committedCount / totalCommits) * 100) : 0

  const isWorking = task.status === 'refining' || task.status === 'coding' || task.status === 'approved'
  const isFailed = task.status === 'failed'
  const isDone = isPrCard && task.status === 'done'
  const isReview =
    isPrCard &&
    ['awaiting_review', 'review', 'merge_conflicts', 'pr_created', 'changes_requested'].includes(task.status)

  const checksRunning = areChecksRunning(task)
  const reviewRunning = isAdversarialReviewRunning(task)
  const checksAreStale = isVerificationStale(task)
  const reviewIsStale = isAdversarialReviewStale(task)
  const openAiIssues = openAdversarialIssuesCount(task.adversarial_review)

  const title = spec?.title ?? task.title
  const branchName = spec?.branch_name ?? task.branch_name
  const targetBranch = spec?.base_branch ?? task.target_branch

  const accentBorderClass = isFailed
    ? 'border-l-red-500'
    : isDone
      ? 'border-l-emerald-500'
      : isWorking
        ? 'border-l-blue-500'
        : isReview
          ? 'border-l-purple-500'
          : 'border-l-slate-400'

  const progressBarClass = isFailed
    ? 'bg-destructive'
    : isDone
      ? 'bg-emerald-500'
      : isWorking
        ? 'bg-blue-500'
        : 'bg-purple-500'

  const handleOpenCard = () => {
    openDrawer(task.id)
  }

  const handleToggleCommits = (e: React.MouseEvent) => {
    e.stopPropagation()
    setCommitsExpanded((prev) => !prev)
  }

  const handleOpenCommit = (e: React.MouseEvent, commitTask: Task) => {
    e.stopPropagation()
    openDrawer(commitTask.id)
  }

  return (
    <article
      onClick={handleOpenCard}
      data-testid={`spec-master-card-${task.spec_id ?? task.id}`}
      className={cn(
        'group relative w-full min-w-0 overflow-hidden rounded-lg border border-l-4 bg-card p-3 shadow-sm cursor-pointer',
        'transition-all duration-200 ease-out',
        'hover:border-accent hover:shadow-md hover:-translate-y-0.5',
        accentBorderClass,
        isWorking && 'border-primary/50',
        isFailed && 'border-destructive/50',
      )}
    >
      {/* Active pulse indicator */}
      {isWorking && (
        <div className="absolute -top-1 -right-1 h-3 w-3">
          <span className="absolute inline-flex h-full w-full animate-ping rounded-full bg-primary/75 opacity-75" />
          <span className="relative inline-flex h-3 w-3 rounded-full bg-primary" />
        </div>
      )}

      <div className="space-y-2 min-w-0">
        {/* Spec header row */}
        <div className="flex items-center justify-between gap-2 min-w-0">
          <span className="inline-flex items-center gap-1 text-xs font-semibold text-purple-600 dark:text-purple-400 shrink-0">
            <GitPullRequest className="h-3.5 w-3.5 shrink-0" aria-hidden />
            {isPrCard ? 'Spec · PR' : 'Spec'}
          </span>
          {totalCommits > 0 && (
            <span className="rounded border bg-muted/60 px-1.5 py-0.5 font-mono text-xs text-muted-foreground shrink-0">
              {committedCount}/{totalCommits} commits
            </span>
          )}
        </div>

        {/* Spec title (keyboard-accessible button, avoids nested interactive roles) */}
        <h4 className="text-sm font-semibold leading-snug text-foreground min-w-0">
          <button
            type="button"
            onClick={(e) => {
              e.stopPropagation()
              handleOpenCard()
            }}
            className="w-full text-left line-clamp-2 break-words group-hover:text-primary focus:outline-none focus-visible:underline"
          >
            {truncateText(title, 80)}
          </button>
        </h4>

        {/* Branch badge */}
        {branchName && (
          <div
            title={targetBranch ? `${branchName} → ${targetBranch}` : branchName}
            className="flex items-center gap-1.5 rounded border bg-muted/40 px-2 py-1 font-mono text-xs text-muted-foreground min-w-0 overflow-hidden"
          >
            <GitBranch className="h-3 w-3 shrink-0" aria-hidden />
            <span className="truncate min-w-0 flex-1">{branchName}</span>
            {targetBranch && <span className="shrink-0 opacity-75">→ {targetBranch}</span>}
          </div>
        )}

        {/* Status + progress bar */}
        <div className="space-y-1.5 min-w-0">
          <div className="flex flex-wrap items-center gap-1.5">
            <StatusBadge status={task.status} className="text-xs" />

            {isWorking && <Loader2 className="h-3 w-3 animate-spin text-primary shrink-0" />}
            {isFailed && <AlertCircle className="h-3 w-3 text-destructive shrink-0" />}

            {/* Active spec_task step label while implementing */}
            {!isPrCard && task.kind === 'spec_task' && task.spec_order && (
              <span className="text-xs text-muted-foreground truncate max-w-full">
                Paso {task.spec_order}/{totalCommits || task.spec_order}: {truncateText(task.title, 32)}
              </span>
            )}
          </div>

          {totalCommits > 0 && (
            <div
              className="h-1.5 w-full overflow-hidden rounded-full bg-muted"
              role="progressbar"
              aria-valuenow={committedCount}
              aria-valuemin={0}
              aria-valuemax={totalCommits}
              aria-label={`${committedCount} of ${totalCommits} commits`}
            >
              <div
                className={cn('h-full rounded-full transition-all duration-300', progressBarClass)}
                style={{ width: `${progressPct}%` }}
              />
            </div>
          )}
        </div>

        {/* Verification & Adversarial Review badges on Spec PR */}
        {isPrCard && (
          <div className="flex flex-wrap items-center gap-1.5">
            {checksRunning && (
              <span className="rounded bg-blue-500/10 px-1.5 py-0.5 text-xs font-medium text-blue-700 dark:text-blue-400">
                Running checks…
              </span>
            )}
            {reviewRunning && (
              <span className="rounded bg-purple-500/10 px-1.5 py-0.5 text-xs font-medium text-purple-700 dark:text-purple-400">
                Running AI review…
              </span>
            )}

            {checksAreStale && task.status === 'awaiting_review' && (
              <span className="rounded bg-amber-500/10 px-1.5 py-0.5 text-xs font-medium text-amber-700 dark:text-amber-400">
                Checks out of date
              </span>
            )}
            {task.verification && !checksAreStale && !checksRunning && (
              isVerificationClean(task.verification) ? (
                <span className="inline-flex items-center gap-1 rounded bg-emerald-500/10 px-1.5 py-0.5 text-xs font-medium text-emerald-700 dark:text-emerald-400">
                  <CheckCircle2 className="h-3 w-3" aria-hidden />
                  Checks OK
                </span>
              ) : areChecksCanceled(task.verification.notes) ? (
                <span className="rounded bg-muted px-1.5 py-0.5 text-xs text-muted-foreground">
                  Checks canceled
                </span>
              ) : (
                <span className="rounded bg-destructive/10 px-1.5 py-0.5 text-xs font-medium text-destructive">
                  Checks failed
                </span>
              )
            )}

            {reviewIsStale && task.status === 'awaiting_review' && (
              <span className="rounded bg-amber-500/10 px-1.5 py-0.5 text-xs font-medium text-amber-700 dark:text-amber-400">
                Review AI desactualizado
              </span>
            )}
            {task.adversarial_review?.status === 'completed' && !reviewIsStale && (
              openAiIssues > 0 ? (
                <span className="inline-flex items-center gap-1 rounded bg-amber-500/10 px-1.5 py-0.5 text-xs font-medium text-amber-700 dark:text-amber-400">
                  <ShieldAlert className="h-3 w-3" aria-hidden />
                  {openAiIssues} {openAiIssues === 1 ? 'hallazgo AI' : 'hallazgos AI'}
                </span>
              ) : (
                <span className="inline-flex items-center gap-1 rounded bg-emerald-500/10 px-1.5 py-0.5 text-xs font-medium text-emerald-700 dark:text-emerald-400">
                  <ShieldCheck className="h-3 w-3" aria-hidden />
                  Review AI OK
                </span>
              )
            )}
            {task.adversarial_review?.status === 'failed' && task.status === 'awaiting_review' && (
              <span className="rounded bg-destructive/10 px-1.5 py-0.5 text-xs font-medium text-destructive">
                Review AI failed
              </span>
            )}
          </div>
        )}

        {/* Collapsible commits list (collapsed by default) */}
        {specTasks.length > 0 && (
          <div className="pt-0.5 min-w-0">
            <button
              type="button"
              onClick={handleToggleCommits}
              aria-expanded={commitsExpanded}
              className="flex w-full min-w-0 items-center justify-between gap-2 rounded-md border bg-muted/40 px-2 py-1 text-xs font-medium text-foreground transition-colors hover:border-primary/50 hover:bg-muted/70"
            >
              <span className="inline-flex items-center gap-1 min-w-0 truncate">
                <ChevronRight
                  className={cn('h-3.5 w-3.5 shrink-0 transition-transform', commitsExpanded && 'rotate-90')}
                  aria-hidden
                />
                {commitsExpanded ? 'Ocultar' : 'Ver'} {specTasks.length}{' '}
                {specTasks.length === 1 ? 'commit' : 'commits'}
              </span>
              <span className="shrink-0 font-mono text-muted-foreground">
                {committedCount}/{specTasks.length}
              </span>
            </button>

            {commitsExpanded && (
              <div className="mt-1.5 space-y-0.5 border-t pt-1.5 min-w-0">
                {specTasks.map((commitTask) => {
                  const committed = commitTask.status === 'done'
                  const coding = commitTask.status === 'coding'
                  const failed = commitTask.status === 'failed'
                  return (
                    <button
                      key={commitTask.id}
                      type="button"
                      onClick={(e) => handleOpenCommit(e, commitTask)}
                      className="flex w-full min-w-0 items-center justify-between gap-2 rounded px-1.5 py-1 text-left text-xs transition-colors hover:bg-muted/70"
                    >
                      <span className="flex items-center gap-1.5 min-w-0 flex-1">
                        <span
                          className={cn(
                            'h-2 w-2 shrink-0 rounded-full',
                            committed
                              ? 'bg-emerald-500'
                              : coding
                                ? 'bg-blue-500 animate-pulse'
                                : failed
                                  ? 'bg-destructive'
                                  : 'border border-muted-foreground/40 bg-transparent',
                          )}
                          aria-hidden
                        />
                        <span className="shrink-0 font-mono text-muted-foreground">
                          {commitTask.spec_order ?? '?'}
                        </span>
                        <span
                          className={cn(
                            'truncate min-w-0 flex-1 text-foreground',
                            !committed && !coding && !failed && 'text-muted-foreground',
                          )}
                        >
                          {commitTask.title}
                        </span>
                      </span>
                      {committed && commitTask.commit_sha ? (
                        <code className="shrink-0 font-mono text-muted-foreground">
                          {shortSha(commitTask.commit_sha)}
                        </code>
                      ) : coding ? (
                        <span className="shrink-0 font-medium text-blue-600 dark:text-blue-400">Coding</span>
                      ) : failed ? (
                        <span className="shrink-0 font-medium text-destructive">Failed</span>
                      ) : (
                        <span className="shrink-0 text-muted-foreground">Pendiente</span>
                      )}
                    </button>
                  )
                })}
              </div>
            )}
          </div>
        )}
      </div>

      {/* Footer */}
      <div className="mt-2.5 flex items-center justify-between gap-2 border-t pt-2 text-xs text-muted-foreground">
        <span className="truncate">{formatRelativeTime(task.updated_at)}</span>
        {hasUnreadComments && (
          <span className="inline-flex shrink-0 items-center gap-1 text-blue-500 dark:text-blue-400">
            <MessageSquare className="h-3 w-3" />
            {unreadCount}
          </span>
        )}
      </div>
    </article>
  )
}
