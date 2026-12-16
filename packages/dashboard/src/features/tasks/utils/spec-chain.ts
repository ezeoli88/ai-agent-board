import type { AdversarialReview, SpecPrVerification } from '@dash-agent/shared'
import type { Task, TaskStatus } from '../types'

/** True for the cards the server manages as part of a spec chain (spec task or spec PR). */
export function isChainTask(task: Pick<Task, 'kind'>): boolean {
  return task.kind === 'spec_task' || task.kind === 'spec_pr'
}

/**
 * True while the server starts or commits the merge of a spec PR. The card is `approved` then, as
 * it is while the PR is being created, but it still has its conflicting files (maybe none named).
 */
export function isMergeRunning(task: Pick<Task, 'kind' | 'status' | 'conflict_files'>): boolean {
  return task.kind === 'spec_pr' && task.status === 'approved' && task.conflict_files != null
}

/** Statuses of a standard task that has not started, so it has no worktree yet. */
const STATUSES_BEFORE_START: readonly TaskStatus[] = ['draft', 'backlog', 'refining', 'pending_approval']

/**
 * True when the task's code can be opened in VS Code: the repository's checkout for a card of
 * a spec chain, or the worktree of a standard task, which it keeps from its start until it is
 * deleted. Just after the start the worktree may still be missing; the server then says so.
 */
export function canOpenInEditor(task: Pick<Task, 'kind' | 'status' | 'conflict_files'>): boolean {
  if (isChainTask(task)) return task.status !== 'draft' && !isMergeRunning(task)
  return !STATUSES_BEFORE_START.includes(task.status)
}

/** First 7 characters of a commit sha. */
export function shortSha(sha: string): string {
  return sha.slice(0, 7)
}

/**
 * A verification is clean when the agent finished and the tests passed or did not apply. It says
 * nothing about commits made later: check `isVerificationStale` first.
 */
export function isVerificationClean(verification: SpecPrVerification): boolean {
  return verification.result === 'done' && (verification.tests === 'pass' || verification.tests === 'n/a')
}

/**
 * True when the spec PR got commits (a change request's, a merge, the user's) after its checks
 * ran, so their result no longer tells about the branch. Same rule as the server's. A card without
 * a commit of its own is still at the last task's, where the first checks ran.
 */
export function isVerificationStale(task: Pick<Task, 'commit_sha' | 'verification'>): boolean {
  return !!task.verification && !!task.commit_sha && task.verification.commit_sha !== task.commit_sha
}

/** Which commit stale checks ran on, when it was recorded. */
export function staleChecksText(verification: Pick<SpecPrVerification, 'commit_sha'>): string {
  const ranOn = verification.commit_sha ? ` on ${shortSha(verification.commit_sha)},` : ''
  return `The checks ran${ranOn} before the last commits.`
}

/**
 * True while a read-only adversarial code review holds this spec PR card.
 */
export function isAdversarialReviewRunning(
  task: Pick<Task, 'kind' | 'status' | 'adversarial_review'>,
): boolean {
  return (
    task.kind === 'spec_pr' &&
    task.status === 'coding' &&
    task.adversarial_review?.status === 'running'
  )
}

/**
 * True when the spec PR got commits after its completed adversarial review ran.
 */
export function isAdversarialReviewStale(
  task: Pick<Task, 'commit_sha' | 'adversarial_review'>,
): boolean {
  return (
    task.adversarial_review?.status === 'completed' &&
    !!task.commit_sha &&
    task.adversarial_review.commit_sha !== task.commit_sha
  )
}

/** Count of unresolved blocker + warning findings in a completed adversarial review. */
export function openAdversarialIssuesCount(review: AdversarialReview | null | undefined): number {
  if (!review || review.status !== 'completed') return 0
  return review.findings.filter((f) => !f.resolved && f.severity !== 'nit').length
}

/** Count of unresolved blocker findings in a completed adversarial review. */
export function openAdversarialBlockersCount(review: AdversarialReview | null | undefined): number {
  if (!review || review.status !== 'completed') return 0
  return review.findings.filter((f) => !f.resolved && f.severity === 'blocker').length
}

/**
 * True while the checks of a spec PR run, the first time or again: the server clears the old
 * result when they start. A change request or adversarial review also runs as `coding`,
 * but keeps the verification result (or marks adversarial_review as `running`).
 */
export function areChecksRunning(
  task: Pick<Task, 'kind' | 'status' | 'verification' | 'adversarial_review'>,
): boolean {
  return (
    task.kind === 'spec_pr' &&
    task.status === 'coding' &&
    !task.verification &&
    !isAdversarialReviewRunning(task)
  )
}

/**
 * Display badge override for `spec_pr` runs that share the internal `coding`
 * checkout lock (read-only adversarial review or verification checks).
 */
export function getChainStatusBadgeOverride(
  task: Pick<Task, 'kind' | 'status' | 'verification' | 'adversarial_review'>,
): { label: string; variant: 'purple' | 'default' } | null {
  if (isAdversarialReviewRunning(task)) {
    return { label: 'AI Review', variant: 'purple' }
  }
  if (areChecksRunning(task)) {
    return { label: 'Verifying', variant: 'default' }
  }
  return null
}
