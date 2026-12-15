import { describe, it, expect } from 'vitest'
import { createBriefState, createMockSpec, createMockValidation } from '@/test/fixtures'
import {
  canSendToTasks,
  currentValidation,
  documentMark,
  getSteps,
  getListHint,
  hasPendingQuestion,
  isActiveStage,
  isBriefReady,
  isNotStarted,
  isOverridden,
  needsBriefConfirm,
  opensOnDocument,
} from '../stage'
import type { Spec } from '../../types'

type Case = {
  name: string
  spec: Partial<Spec>
  steps: [string, string, string, string]
  hint: { text: string; tone: 'info' | 'warning' | 'success' | 'muted' }
}

function gapsValidation(n: number) {
  return createMockValidation({
    coverage: 60,
    gaps: Array.from({ length: n }, (_, i) => ({
      id: `V00${i + 1}`,
      kind: 'missing' as const,
      artifact: 'tasks' as const,
      description: 'Not covered',
    })),
  })
}

const cases: Case[] = [
  {
    name: 'refine + draft',
    spec: { stage: 'refine', status: 'draft' },
    steps: ['current', 'pending', 'pending', 'pending'],
    hint: { text: 'Not started', tone: 'muted' },
  },
  {
    name: 'refine + cancelled',
    spec: { stage: 'refine', status: 'cancelled', refine_messages: [{ role: 'user', content: 'x', at: 't' }] },
    steps: ['current', 'pending', 'pending', 'pending'],
    hint: { text: 'Stopped', tone: 'muted' },
  },
  {
    name: 'refine + generating',
    spec: { stage: 'refine', status: 'generating' },
    steps: ['running', 'pending', 'pending', 'pending'],
    hint: { text: 'Agent is thinking…', tone: 'info' },
  },
  {
    name: 'refine + ready + unconfirmed brief',
    spec: { stage: 'refine', status: 'ready', brief: '# Brief', brief_state: createBriefState(), brief_confirmed_at: null },
    steps: ['current', 'pending', 'pending', 'pending'],
    hint: { text: 'Brief ready to confirm', tone: 'warning' },
  },
  {
    name: 'refine + ready + brief with an open category',
    spec: {
      stage: 'refine',
      status: 'ready',
      brief: '# Stale brief',
      brief_state: createBriefState({ ui_flow: 'ambiguous' }),
      refine_messages: [{ role: 'agent', content: 'q?', at: 't' }],
    },
    steps: ['current', 'pending', 'pending', 'pending'],
    hint: { text: 'Asking you something', tone: 'warning' },
  },
  {
    name: 'refine + ready + clear brief + a question that waits for an answer',
    spec: {
      stage: 'refine',
      status: 'ready',
      brief: '# Brief',
      brief_state: createBriefState(),
      refine_messages: [{ role: 'agent', content: 'q?', at: 't' }],
    },
    steps: ['current', 'pending', 'pending', 'pending'],
    hint: { text: 'Asking you something', tone: 'warning' },
  },
  {
    name: 'refine + ready + asking',
    spec: { stage: 'refine', status: 'ready', brief: null, refine_messages: [{ role: 'agent', content: 'q?', at: 't' }] },
    steps: ['current', 'pending', 'pending', 'pending'],
    hint: { text: 'Asking you something', tone: 'warning' },
  },
  {
    name: 'refine + failed',
    spec: { stage: 'refine', status: 'failed', refine_messages: [{ role: 'user', content: 'x', at: 't' }] },
    steps: ['warning', 'pending', 'pending', 'pending'],
    hint: { text: 'Agent run failed', tone: 'warning' },
  },
  {
    name: 'generate + generating',
    spec: { stage: 'generate', status: 'generating' },
    steps: ['done', 'running', 'pending', 'pending'],
    hint: { text: 'Writing spec…', tone: 'info' },
  },
  {
    name: 'generate + cancelled',
    spec: { stage: 'generate', status: 'cancelled' },
    steps: ['done', 'current', 'pending', 'pending'],
    hint: { text: 'Stopped', tone: 'muted' },
  },
  {
    name: 'generate + ready',
    spec: { stage: 'generate', status: 'ready' },
    steps: ['done', 'current', 'pending', 'pending'],
    hint: { text: 'Ready to write spec', tone: 'muted' },
  },
  {
    name: 'validate + generating',
    spec: { stage: 'validate', status: 'generating' },
    steps: ['done', 'done', 'running', 'pending'],
    hint: { text: 'Checking gaps…', tone: 'info' },
  },
  {
    name: 'validate + cancelled',
    spec: { stage: 'validate', status: 'cancelled' },
    steps: ['done', 'done', 'current', 'pending'],
    hint: { text: 'Stopped', tone: 'muted' },
  },
  {
    name: 'validate + ready + gaps',
    spec: { stage: 'validate', status: 'ready', validation: gapsValidation(3) },
    steps: ['done', 'done', 'warning', 'pending'],
    hint: { text: '3 gaps', tone: 'warning' },
  },
  {
    name: 'validate + ready + 1 gap',
    spec: { stage: 'validate', status: 'ready', validation: gapsValidation(1) },
    steps: ['done', 'done', 'warning', 'pending'],
    hint: { text: '1 gap', tone: 'warning' },
  },
  {
    name: 'validate + ready + gaps + override',
    spec: {
      stage: 'validate',
      status: 'ready',
      validation: gapsValidation(2),
      validation_override: { iteration: 1, at: 't' },
    },
    steps: ['done', 'done', 'done', 'current'],
    hint: { text: 'Ready to code (override)', tone: 'success' },
  },
  {
    name: 'validate + ready + 0 gaps',
    spec: { stage: 'validate', status: 'ready', validation: createMockValidation() },
    steps: ['done', 'done', 'done', 'current'],
    hint: { text: 'Ready to code', tone: 'success' },
  },
  {
    name: 'validate + ready + stale validation',
    spec: { stage: 'validate', status: 'ready', validation: createMockValidation({ stale: true }) },
    steps: ['done', 'done', 'current', 'pending'],
    hint: { text: 'Not checked', tone: 'warning' },
  },
  {
    name: 'generate + failed',
    spec: { stage: 'generate', status: 'failed' },
    steps: ['done', 'warning', 'pending', 'pending'],
    hint: { text: 'Agent run failed', tone: 'warning' },
  },
  {
    name: 'validate + ready + no validation',
    spec: { stage: 'validate', status: 'ready' },
    steps: ['done', 'done', 'current', 'pending'],
    hint: { text: 'Not checked', tone: 'warning' },
  },
  {
    name: 'sent as a single task',
    spec: { stage: 'sent', status: 'ready', task_id: 'task-9' },
    steps: ['done', 'done', 'done', 'done'],
    hint: { text: 'Task created', tone: 'success' },
  },
  {
    name: 'sent, its task deleted',
    spec: { stage: 'sent', status: 'ready', task_id: null },
    steps: ['done', 'done', 'done', 'done'],
    hint: { text: 'No linked task', tone: 'warning' },
  },
  {
    name: 'sent chain generating',
    spec: { stage: 'sent', status: 'generating', branch_name: 'spec/x-1' },
    steps: ['done', 'done', 'done', 'done'],
    hint: { text: 'Implementing\u2026', tone: 'info' },
  },
  {
    name: 'sent chain failed',
    spec: { stage: 'sent', status: 'failed', branch_name: 'spec/x-1' },
    steps: ['done', 'done', 'done', 'done'],
    hint: { text: 'A task failed', tone: 'warning' },
  },
  {
    name: 'sent chain cancelled',
    spec: { stage: 'sent', status: 'cancelled', branch_name: 'spec/x-1' },
    steps: ['done', 'done', 'done', 'done'],
    hint: { text: 'Stopped', tone: 'warning' },
  },
  {
    name: 'sent chain ready',
    spec: { stage: 'sent', status: 'ready', branch_name: 'spec/x-1' },
    steps: ['done', 'done', 'done', 'done'],
    hint: { text: 'In review', tone: 'success' },
  },
  {
    name: 'closed cancelled',
    spec: { stage: 'closed', status: 'cancelled', branch_name: 'spec/x-1' },
    steps: ['done', 'done', 'done', 'done'],
    hint: { text: 'Cancelled', tone: 'muted' },
  },
  {
    name: 'closed',
    spec: { stage: 'closed', status: 'ready' },
    steps: ['done', 'done', 'done', 'done'],
    hint: { text: 'Done', tone: 'muted' },
  },
]

describe('stage helpers', () => {
  it.each(cases)('$name', ({ spec, steps, hint }) => {
    const s = createMockSpec(spec)
    expect(getSteps(s).map((x) => x.state)).toEqual(steps)
    expect(getListHint(s)).toEqual(hint)
  })

  it('labels the steps', () => {
    expect(getSteps(createMockSpec()).map((s) => s.label)).toEqual([
      'Clarify idea',
      'Write spec',
      'Check gaps',
      'Start coding',
    ])
    expect(getSteps(createMockSpec()).map((s) => s.key)).toEqual(['refine', 'generate', 'validate', 'send'])
  })

  it('treats a legacy-looking spec as not started', () => {
    const legacy = createMockSpec({
      stage: 'refine',
      status: 'ready',
      draft_spec: '# old spec',
      refine_messages: [],
      brief: null,
    })
    expect(isNotStarted(legacy)).toBe(true)
    expect(getListHint(legacy)).toEqual({ text: 'Not started', tone: 'muted' })
  })

  it('is not "not started" once the conversation has begun', () => {
    expect(isNotStarted(createMockSpec({ stage: 'refine', status: 'generating' }))).toBe(false)
    expect(
      isNotStarted(createMockSpec({ stage: 'refine', status: 'ready', brief: '# b' })),
    ).toBe(false)
    expect(isNotStarted(createMockSpec({ stage: 'validate', status: 'draft' }))).toBe(false)
  })

  it('isBriefReady needs refine, a non-blank brief and all six categories clear', () => {
    const ready = { stage: 'refine' as const, status: 'ready' as const, brief: '# Brief', brief_state: createBriefState() }
    expect(isBriefReady(createMockSpec(ready))).toBe(true)
    expect(isBriefReady(createMockSpec({ ...ready, brief: '  \n ' }))).toBe(false)
    expect(isBriefReady(createMockSpec({ ...ready, brief: null }))).toBe(false)
    expect(isBriefReady(createMockSpec({ ...ready, brief_state: null }))).toBe(false)
    expect(isBriefReady(createMockSpec({ ...ready, brief_state: createBriefState({ done_criteria: 'missing' }) }))).toBe(false)
    expect(isBriefReady(createMockSpec({ ...ready, stage: 'generate' }))).toBe(false)
  })

  // The server keeps the brief when a turn ends in a question, and refuses to confirm it.
  it('a question that waits for an answer takes the brief out of the way', () => {
    const question = { role: 'agent' as const, content: 'Which currency?', at: 't' }
    const answer = { role: 'user' as const, content: 'EUR', at: 't' }
    const spec = (refine_messages: Spec['refine_messages']) =>
      createMockSpec({ status: 'ready', brief: '# Brief', brief_state: createBriefState(), refine_messages })

    const asking = spec([answer, question])
    expect(hasPendingQuestion(asking)).toBe(true)
    expect(isBriefReady(asking)).toBe(false)
    expect(needsBriefConfirm(asking)).toBe(false)
    // The next step is in the chat.
    expect(opensOnDocument(asking)).toBe(false)
    expect(documentMark(asking)).toBeUndefined()

    for (const messages of [[], [question, answer]]) {
      expect(hasPendingQuestion(spec(messages))).toBe(false)
      expect(isBriefReady(spec(messages))).toBe(true)
    }
  })

  it.each<[Spec['status'], boolean]>([
    ['ready', true],
    ['generating', false],
    ['failed', false],
    ['cancelled', false],
  ])('needsBriefConfirm with a ready brief and status %s is %s', (status, expected) => {
    const spec = createMockSpec({ status, brief: '# Brief', brief_state: createBriefState() })
    expect(needsBriefConfirm(spec)).toBe(expected)
    // Where only one pane fits, such a spec opens on the brief, otherwise on the chat.
    expect(opensOnDocument(spec)).toBe(expected)
  })

  it('needsBriefConfirm is false without a brief that can be confirmed', () => {
    expect(needsBriefConfirm(createMockSpec({ status: 'ready' }))).toBe(false)
    const open = createBriefState({ user: 'ambiguous' })
    expect(needsBriefConfirm(createMockSpec({ status: 'ready', brief: '# Brief', brief_state: open }))).toBe(false)
  })

  it('opensOnDocument is true for the spec and its check, whatever the status', () => {
    for (const stage of ['generate', 'validate'] as const) {
      for (const status of ['ready', 'generating', 'failed'] as const) {
        expect(opensOnDocument(createMockSpec({ stage, status }))).toBe(true)
      }
    }
  })

  it('documentMark is there when the document waits for the user', () => {
    const brief = { brief: '# Brief', brief_state: createBriefState() }
    expect(documentMark(createMockSpec({ status: 'ready' }))).toBeUndefined()
    expect(documentMark(createMockSpec({ status: 'ready', ...brief }))).toBe('Ready')
    // The next step is in the chat: wait, or retry.
    for (const status of ['generating', 'failed', 'cancelled'] as const) {
      expect(documentMark(createMockSpec({ status, ...brief }))).toBeUndefined()
    }
    for (const stage of ['generate', 'validate'] as const) {
      expect(documentMark(createMockSpec({ stage, status: 'generating' }))).toBeUndefined()
      for (const status of ['ready', 'failed', 'cancelled'] as const) {
        expect(documentMark(createMockSpec({ stage, status }))).toBe('Your turn')
      }
    }
  })

  it('isActiveStage', () => {
    expect(isActiveStage(createMockSpec({ stage: 'refine' }))).toBe(true)
    expect(isActiveStage(createMockSpec({ stage: 'generate' }))).toBe(true)
    expect(isActiveStage(createMockSpec({ stage: 'validate' }))).toBe(true)
    expect(isActiveStage(createMockSpec({ stage: 'sent' }))).toBe(false)
    expect(isActiveStage(createMockSpec({ stage: 'closed' }))).toBe(false)
  })

  describe('validation helpers', () => {
    const base = { stage: 'validate' as const, status: 'ready' as const }

    it('currentValidation ignores a missing or stale validation', () => {
      expect(currentValidation(createMockSpec(base))).toBeNull()
      expect(currentValidation(createMockSpec({ ...base, validation: createMockValidation({ stale: true }) }))).toBeNull()
      const v = createMockValidation()
      expect(currentValidation(createMockSpec({ ...base, validation: v }))).toBe(v)
    })

    it('isOverridden compares the override iteration with the current validation', () => {
      const validation = createMockValidation({ iteration: 2 })
      expect(isOverridden(createMockSpec({ ...base, validation, validation_override: { iteration: 2, at: 't' } }))).toBe(true)
      expect(isOverridden(createMockSpec({ ...base, validation, validation_override: { iteration: 1, at: 't' } }))).toBe(false)
      expect(isOverridden(createMockSpec({ ...base, validation, validation_override: null }))).toBe(false)
      expect(isOverridden(createMockSpec({ ...base, validation: null, validation_override: { iteration: 2, at: 't' } }))).toBe(false)
    })

    it('canSendToTasks is true with 0 gaps or an override of this iteration', () => {
      expect(canSendToTasks(createMockSpec({ ...base, validation: createMockValidation() }))).toBe(true)
      expect(
        canSendToTasks(
          createMockSpec({ ...base, validation: gapsValidation(2), validation_override: { iteration: 1, at: 't' } }),
        ),
      ).toBe(true)
    })

    it('canSendToTasks is false when gaps are open, stale, generating or overridden at an older iteration', () => {
      expect(canSendToTasks(createMockSpec({ ...base, validation: gapsValidation(2) }))).toBe(false)
      expect(canSendToTasks(createMockSpec({ ...base, validation: createMockValidation({ stale: true }) }))).toBe(false)
      expect(canSendToTasks(createMockSpec({ ...base, status: 'generating', validation: createMockValidation() }))).toBe(false)
      expect(canSendToTasks(createMockSpec({ ...base, validation: null }))).toBe(false)
      expect(canSendToTasks(createMockSpec({ ...base, stage: 'generate', validation: createMockValidation() }))).toBe(false)
      expect(
        canSendToTasks(
          createMockSpec({
            ...base,
            validation: { ...gapsValidation(2), iteration: 2 },
            validation_override: { iteration: 1, at: 't' },
          }),
        ),
      ).toBe(false)
    })
  })
})
