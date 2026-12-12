import type { SpecPrVerification } from '@dash-agent/shared'
import type { Task } from '../types'

/** True for the cards the server manages as part of a spec chain (spec task or spec PR). */
export function isChainTask(task: Pick<Task, 'kind'>): boolean {
  return task.kind === 'spec_task' || task.kind === 'spec_pr'
}

/** First 7 characters of a commit sha. */
export function shortSha(sha: string): string {
  return sha.slice(0, 7)
}

/** A verification is clean when the agent finished and the tests passed or did not apply. */
export function isVerificationClean(verification: SpecPrVerification): boolean {
  return verification.result === 'done' && (verification.tests === 'pass' || verification.tests === 'n/a')
}
