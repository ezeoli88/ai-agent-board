import { readFileSync } from 'node:fs'
import { describe, it, expect } from 'vitest'
import { takesMessagesWhileRunning } from '../agent-messages'

describe('takesMessagesWhileRunning', () => {
  it.each([
    ['ClaudeCode', 'claude-code'],
    ['Codex', 'codex'],
    ['Gemini', 'gemini'],
    ['Copilot', 'copilot'],
  ] as const)('says of %s what the server does with its input', (variant, agentType) => {
    const source = readFileSync('../server-rs/src/agent/cli_runner.rs', 'utf8')
    const command = source.split(`AgentType::${variant} => {`)[1].split('AgentType::')[0]
    const staysOpen = command.includes('use_stdin: true') && command.includes('close_stdin_after_prompt: false')
    expect(takesMessagesWhileRunning(agentType)).toBe(staysOpen)
  })

  it('is true for an API agent, and false when the server falls back to Claude Code', () => {
    expect(takesMessagesWhileRunning('minimax')).toBe(true)
    expect(takesMessagesWhileRunning('openrouter')).toBe(false)
    expect(takesMessagesWhileRunning(null)).toBe(false)
    expect(takesMessagesWhileRunning(undefined)).toBe(false)
  })
})
