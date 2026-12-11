import { BRIEF_CATEGORIES, type Spec } from '../types'

export type StepKey = 'refine' | 'generate' | 'validate' | 'send'
export type StepState = 'done' | 'current' | 'running' | 'warning' | 'pending'
export type HintTone = 'info' | 'warning' | 'success' | 'muted'

export interface Step {
  key: StepKey
  label: string
  state: StepState
}

const STEPS: { key: StepKey; label: string }[] = [
  { key: 'refine', label: 'Refine' },
  { key: 'generate', label: 'Generate' },
  { key: 'validate', label: 'Validate' },
  { key: 'send', label: 'Send to Tasks' },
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

export function getSteps(spec: Spec): Step[] {
  const current = stageIndex(spec.stage)
  return STEPS.map(({ key, label }, i): Step => {
    let state: StepState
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
 * True when the agent's brief can be confirmed: stage `refine`, a non-blank
 * brief and all six categories `clear`. The server refuses anything else.
 */
export function isBriefReady(spec: Spec): boolean {
  if (spec.stage !== 'refine' || !spec.brief?.trim()) return false
  const categories = spec.brief_state?.categories
  return !!categories && BRIEF_CATEGORIES.every((c) => categories[c] === 'clear')
}

export function getListHint(spec: Spec): { text: string; tone: HintTone } {
  if (spec.stage === 'sent') return { text: 'Sent to Tasks', tone: 'success' }
  if (spec.stage === 'closed') return { text: 'Done', tone: 'muted' }
  if (isNotStarted(spec)) return { text: 'Not started', tone: 'muted' }
  if (spec.status === 'failed') return { text: 'Agent run failed', tone: 'warning' }
  if (spec.stage === 'refine') {
    if (spec.status === 'cancelled') return { text: 'Stopped', tone: 'muted' }
    if (spec.status === 'generating') return { text: 'Agent is thinking…', tone: 'info' }
    if (isBriefReady(spec)) return { text: 'Brief ready to confirm', tone: 'warning' }
    return { text: 'Asking you something', tone: 'warning' }
  }
  // Phase 1: generate/validate have no UI of their own yet
  return { text: 'Coming in the next phase', tone: 'muted' }
}

export function isActiveStage(spec: Spec): boolean {
  return spec.stage === 'refine' || spec.stage === 'generate' || spec.stage === 'validate'
}
