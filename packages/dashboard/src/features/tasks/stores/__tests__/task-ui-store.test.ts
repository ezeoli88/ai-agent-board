import { describe, it, expect } from 'vitest'
import { useTaskUIStore } from '../task-ui-store'

const STORAGE_KEY = 'dash-agent-task-ui'

describe('last agent choices', () => {
  it('remembers the model and effort per agent, keeping the last agent too', () => {
    const { setLastAgent } = useTaskUIStore.getState()
    setLastAgent('claude-code', 'claude-sonnet-4-5', 'high')
    setLastAgent('codex', 'gpt-5.1-codex', null)

    const state = useTaskUIStore.getState()
    expect(state.lastAgentChoices).toEqual({
      'claude-code': { model: 'claude-sonnet-4-5', effort: 'high' },
      codex: { model: 'gpt-5.1-codex', effort: null },
    })
    expect([state.lastAgentType, state.lastAgentModel, state.lastAgentEffort]).toEqual([
      'codex',
      'gpt-5.1-codex',
      null,
    ])
  })

  it('does not remember anything for no agent', () => {
    useTaskUIStore.getState().setLastAgent(null, null, null)
    expect(useTaskUIStore.getState().lastAgentChoices).toEqual({})
  })

  it('persists the choices', () => {
    useTaskUIStore.getState().setLastAgent('codex', 'gpt-5.1-codex', 'low')

    const saved = JSON.parse(localStorage.getItem(STORAGE_KEY) ?? '{}')
    expect(saved.state.lastAgentChoices).toEqual({ codex: { model: 'gpt-5.1-codex', effort: 'low' } })
  })

  it('keeps the choice saved before the per-agent map existed', async () => {
    // What the previous version saved: only the global last choice
    localStorage.setItem(
      STORAGE_KEY,
      JSON.stringify({
        state: {
          unreadComments: {},
          lastAgentType: 'claude-code',
          lastAgentModel: 'claude-sonnet-4-5',
          lastAgentEffort: 'high',
        },
        version: 0,
      }),
    )

    await useTaskUIStore.persist.rehydrate()

    const state = useTaskUIStore.getState()
    expect(state.lastAgentType).toBe('claude-code')
    expect(state.lastAgentChoices).toEqual({
      'claude-code': { model: 'claude-sonnet-4-5', effort: 'high' },
    })
  })

  it('migrates nothing when no agent was saved', async () => {
    localStorage.setItem(
      STORAGE_KEY,
      JSON.stringify({ state: { unreadComments: {}, lastAgentType: null }, version: 0 }),
    )

    await useTaskUIStore.persist.rehydrate()

    expect(useTaskUIStore.getState().lastAgentChoices).toEqual({})
  })
})
