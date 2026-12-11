import { describe, it, expect } from 'vitest'
import { stripAgentBlocks } from '../strip-agent-blocks'

describe('stripAgentBlocks', () => {
  it('removes a state block and trims', () => {
    expect(
      stripAgentBlocks('Which provider?\n---REFINE_STATE_START---\n{}\n---REFINE_STATE_END---'),
    ).toBe('Which provider?')
  })

  it('leaves text without blocks unchanged', () => {
    expect(stripAgentBlocks('Plain text')).toBe('Plain text')
  })

  it('removes two blocks', () => {
    const text =
      'A\n---REFINE_STATE_START---\n{"a":1}\n---REFINE_STATE_END---\nB\n---BRIEF_START---\n# Brief\n---BRIEF_END---'
    expect(stripAgentBlocks(text)).toBe('A\n\nB')
  })
})
