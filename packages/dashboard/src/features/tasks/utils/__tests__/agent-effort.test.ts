import { describe, it, expect } from 'vitest'
import { AGENT_EFFORTS, type AgentModel } from '@dash-agent/shared'
import {
  AGENT_EFFORT_LABELS,
  getDefaultEffortLabel,
  getEffortLabel,
  getModelEffortLevels,
  isAgentEffort,
  resolveEffortForModel,
} from '../agent-effort'
import { getAgentLabel } from '../agent-display'

const OPUS: AgentModel = {
  id: 'claude-opus-4-5',
  name: 'Claude Opus 4.5',
  effort_levels: ['low', 'medium', 'high', 'max'],
  default_effort: 'medium',
}

const HAIKU: AgentModel = { id: 'claude-haiku-4-5', name: 'Claude Haiku 4.5' }

describe('agent effort utils', () => {
  it('has a label for every effort in the shared vocabulary', () => {
    expect(Object.keys(AGENT_EFFORT_LABELS)).toEqual([...AGENT_EFFORTS])
    expect(AGENT_EFFORT_LABELS.xhigh).toBe('Extra high')
  })

  it('falls back to the raw value for unknown efforts', () => {
    expect(getEffortLabel('high')).toBe('High')
    expect(getEffortLabel('turbo')).toBe('turbo')
  })

  it('validates efforts against the vocabulary', () => {
    expect(isAgentEffort('ultra')).toBe(true)
    expect(isAgentEffort('turbo')).toBe(false)
    expect(isAgentEffort(null)).toBe(false)
  })

  it('returns the model levels, dropping unknown values', () => {
    const withUnknown = { ...OPUS, effort_levels: ['low', 'turbo', 'high'] } as unknown as AgentModel
    expect(getModelEffortLevels(withUnknown)).toEqual(['low', 'high'])
    expect(getModelEffortLevels(HAIKU)).toEqual([])
    expect(getModelEffortLevels(undefined)).toEqual([])
  })

  it('resolves an effort to null when the model does not support it', () => {
    expect(resolveEffortForModel('max', OPUS)).toBe('max')
    expect(resolveEffortForModel('xhigh', OPUS)).toBeNull()
    expect(resolveEffortForModel('high', HAIKU)).toBeNull()
    expect(resolveEffortForModel(null, OPUS)).toBeNull()
  })

  it('labels the Default option with the provider default when known', () => {
    expect(getDefaultEffortLabel(OPUS)).toBe('Default (Medium)')
    expect(getDefaultEffortLabel(HAIKU)).toBe('Default')
  })
})

describe('getAgentLabel', () => {
  it('appends the effort when set', () => {
    expect(getAgentLabel('claude-code', 'claude-opus-4-5', 'high')).toBe(
      'Claude Code / claude-opus-4-5 · High'
    )
  })

  it('omits the effort when it is Default (null)', () => {
    expect(getAgentLabel('claude-code', 'claude-opus-4-5', null)).toBe('Claude Code / claude-opus-4-5')
    expect(getAgentLabel('claude-code', null)).toBe('Claude Code')
  })

  it('returns null for unknown agents', () => {
    expect(getAgentLabel(null, 'x', 'high')).toBeNull()
  })
})
