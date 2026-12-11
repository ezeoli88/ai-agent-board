import { describe, it, expect } from 'vitest'
import { createBriefState, createMockSpec } from '@/test/fixtures'
import { getSteps, getListHint, isActiveStage, isBriefReady, isNotStarted } from '../stage'
import type { Spec } from '../../types'

type Case = {
  name: string
  spec: Partial<Spec>
  steps: [string, string, string, string]
  hint: { text: string; tone: 'info' | 'warning' | 'success' | 'muted' }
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
    hint: { text: 'Coming in the next phase', tone: 'muted' },
  },
  {
    name: 'generate + failed',
    spec: { stage: 'generate', status: 'failed' },
    steps: ['done', 'warning', 'pending', 'pending'],
    hint: { text: 'Agent run failed', tone: 'warning' },
  },
  {
    name: 'validate + ready',
    spec: { stage: 'validate', status: 'ready' },
    steps: ['done', 'done', 'current', 'pending'],
    hint: { text: 'Coming in the next phase', tone: 'muted' },
  },
  {
    name: 'sent',
    spec: { stage: 'sent', status: 'ready' },
    steps: ['done', 'done', 'done', 'done'],
    hint: { text: 'Sent to Tasks', tone: 'success' },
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
      'Refine',
      'Generate',
      'Validate',
      'Send to Tasks',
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

  it('isActiveStage', () => {
    expect(isActiveStage(createMockSpec({ stage: 'refine' }))).toBe(true)
    expect(isActiveStage(createMockSpec({ stage: 'generate' }))).toBe(true)
    expect(isActiveStage(createMockSpec({ stage: 'validate' }))).toBe(true)
    expect(isActiveStage(createMockSpec({ stage: 'sent' }))).toBe(false)
    expect(isActiveStage(createMockSpec({ stage: 'closed' }))).toBe(false)
  })
})
