import { BRIEF_CATEGORIES, type Spec, type Validation } from '../types'

export type StepKey = 'refine' | 'generate' | 'validate' | 'send'
export type StepState = 'done' | 'current' | 'running' | 'warning' | 'pending'
export type HintTone = 'info' | 'warning' | 'success' | 'muted'

export interface Step {
  key: StepKey
  label: string
  state: StepState
}

const STEPS: { key: StepKey; label: string }[] = [
  { key: 'refine', label: 'Clarify idea' },
  { key: 'generate', label: 'Write spec' },
  { key: 'validate', label: 'Check gaps' },
  { key: 'send', label: 'Start coding' },
]

/** Index of the step a stage belongs to; `sent`/`closed` are past the last step. */
function stageIndex(stage: Spec['stage']): number {
  switch (stage) {
    case 'refine':
      return 0
    case 'generate':
      return 1
    case 'validate':
      return 2
    default:
      return STEPS.length
  }
}

/** The validation when present and not stale; a stale one no longer describes the spec. */
export function currentValidation(spec: Spec): Validation | null {
  return spec.validation && !spec.validation.stale ? spec.validation : null
}

/** True when the override was granted for the current validation's iteration. */
export function isOverridden(spec: Spec): boolean {
  const validation = currentValidation(spec)
  return !!validation && spec.validation_override?.iteration === validation.iteration
}

/** True when the spec may be sent to Tasks: validated with no gaps, or gaps overridden. */
export function canSendToTasks(spec: Spec): boolean {
  if (spec.stage !== 'validate' || spec.status !== 'ready') return false
  const validation = currentValidation(spec)
  if (!validation) return false
  return validation.gaps.length === 0 || isOverridden(spec)
}

export function getSteps(spec: Spec): Step[] {
  const current = stageIndex(spec.stage)
  const sendable = canSendToTasks(spec)
  const hasGaps = (currentValidation(spec)?.gaps.length ?? 0) > 0
  return STEPS.map(({ key, label }, i): Step => {
    let state: StepState
    if (spec.stage === 'validate' && spec.status === 'ready') {
      if (sendable && key === 'validate') return { key, label, state: 'done' }
      if (sendable && key === 'send') return { key, label, state: 'current' }
      if (hasGaps && key === 'validate') return { key, label, state: 'warning' }
    }
    if (i < current) state = 'done'
    else if (i > current) state = 'pending'
    else if (spec.status === 'generating') state = 'running'
    else if (spec.status === 'failed') state = 'warning'
    else state = 'current'
    return { key, label, state }
  })
}

/**
 * True when the refine conversation has not begun. Legacy specs (created before
 * the stage flow) look the same: refine + ready, no messages, no brief.
 */
export function isNotStarted(spec: Spec): boolean {
  if (spec.stage !== 'refine') return false
  if (spec.status === 'draft') return true
  return spec.status === 'ready' && spec.refine_messages.length === 0 && !spec.brief
}

/**
 * True when the agent asked something and the user has not answered: the last
 * refine message is the agent's, which is the server's rule too. A brief adds no
 * message, and a turn that ends in a question keeps the brief there was.
 */
export function hasPendingQuestion(spec: Spec): boolean {
  return spec.refine_messages.at(-1)?.role === 'agent'
}

/**
 * True when the agent's brief can be confirmed: stage `refine`, a non-blank
 * brief, no pending question and all six categories `clear`. The server refuses
 * anything else.
 */
export function isBriefReady(spec: Spec): boolean {
  if (spec.stage !== 'refine' || !spec.brief?.trim() || hasPendingQuestion(spec)) return false
  const categories = spec.brief_state?.categories
  return !!categories && BRIEF_CATEGORIES.every((c) => categories[c] === 'clear')
}

/**
 * True when the next step is to confirm the brief. A brief that the agent is
 * reworking, or failed to rework, is still there (`isBriefReady`), but the next
 * step is to wait or to retry.
 */
export function needsBriefConfirm(spec: Spec): boolean {
  return isBriefReady(spec) && spec.status === 'ready'
}

/**
 * Where the panel shows one pane at a time: true when a spec opens on its
 * document (a brief to confirm, or the spec), false when it opens on the chat.
 */
export function opensOnDocument(spec: Spec): boolean {
  return spec.stage !== 'refine' || needsBriefConfirm(spec)
}

/**
 * Word that marks the document's tab when something in it waits for the user.
 * In the refine stage only the brief does: a failed run is retried in the chat.
 */
export function documentMark(spec: Spec): string | undefined {
  if (spec.stage === 'refine') return needsBriefConfirm(spec) ? 'Ready' : undefined
  return spec.status === 'generating' ? undefined : 'Your turn'
}

export function getListHint(spec: Spec): { text: string; tone: HintTone } {
  if (spec.stage === 'sent' && spec.branch_name) {
    if (spec.status === 'generating') return { text: 'Implementing…', tone: 'info' }
    if (spec.status === 'failed') return { text: 'A task failed', tone: 'warning' }
    if (spec.status === 'cancelled') return { text: 'Stopped', tone: 'warning' }
    if (spec.status === 'ready') return { text: 'In review', tone: 'success' }
  }
  if (spec.stage === 'closed' && spec.status === 'cancelled') return { text: 'Cancelled', tone: 'muted' }
  if (spec.stage === 'sent') {
    return spec.task_id ? { text: 'Task created', tone: 'success' } : { text: 'No linked task', tone: 'warning' }
  }
  if (spec.stage === 'closed') return { text: 'Done', tone: 'muted' }
  if (isNotStarted(spec)) return { text: 'Not started', tone: 'muted' }
  if (spec.status === 'failed') return { text: 'Agent run failed', tone: 'warning' }
  if (spec.stage === 'refine') {
    if (spec.status === 'cancelled') return { text: 'Stopped', tone: 'muted' }
    if (spec.status === 'generating') return { text: 'Agent is thinking…', tone: 'info' }
    if (isBriefReady(spec)) return { text: 'Brief ready to confirm', tone: 'warning' }
    return { text: 'Asking you something', tone: 'warning' }
  }
  if (spec.stage === 'generate') {
    if (spec.status === 'generating') return { text: 'Writing spec…', tone: 'info' }
    if (spec.status === 'cancelled') return { text: 'Stopped', tone: 'muted' }
    return { text: 'Ready to write spec', tone: 'muted' }
  }
  // stage === 'validate'
  if (spec.status === 'generating') return { text: 'Checking gaps…', tone: 'info' }
  if (spec.status === 'cancelled') return { text: 'Stopped', tone: 'muted' }
  const validation = currentValidation(spec)
  if (!validation) return { text: 'Not checked', tone: 'warning' }
  if (canSendToTasks(spec)) {
    const overridden = validation.gaps.length > 0 && isOverridden(spec)
    return { text: overridden ? 'Ready to code (override)' : 'Ready to code', tone: 'success' }
  }
  const n = validation.gaps.length
  return { text: n === 1 ? '1 gap' : `${n} gaps`, tone: 'warning' }
}

export function isActiveStage(spec: Spec): boolean {
  return spec.stage === 'refine' || spec.stage === 'generate' || spec.stage === 'validate'
}
