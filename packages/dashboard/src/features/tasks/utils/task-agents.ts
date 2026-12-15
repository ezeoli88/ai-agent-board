import type { AgentType, DetectedAgent } from '@dash-agent/shared'

/**
 * Agents a task can run with: the ones the server has a runner for. OpenRouter
 * is set up in Settings and always detected, but it can't run tasks, and the
 * server rejects it for them (`task_agent_type` in its `agent_validation`).
 */
export const TASK_AGENT_TYPES = ['claude-code', 'codex', 'copilot', 'gemini', 'minimax'] as const satisfies readonly AgentType[]
export type TaskAgentType = (typeof TASK_AGENT_TYPES)[number]

/** True for the agents a task can run with (see `TASK_AGENT_TYPES`). */
export function isTaskAgentType(id: string | null | undefined): id is TaskAgentType {
  return !!id && (TASK_AGENT_TYPES as readonly string[]).includes(id)
}

/**
 * Agents set up with an API key in Settings → Connections. The rest are CLIs,
 * set up by logging in to them.
 */
const API_KEY_AGENT_TYPES: readonly string[] = ['minimax'] satisfies readonly AgentType[]

/**
 * Why a detected agent can't run yet, with where to fix it, or null when it can.
 * The selectors list such an agent disabled, with this text next to its name.
 */
export function getAgentUnavailableReason(
  agent: Pick<DetectedAgent, 'id' | 'installed' | 'authenticated'>
): string | null {
  if (!agent.installed) return 'Not installed'
  if (!agent.authenticated) {
    return API_KEY_AGENT_TYPES.includes(agent.id)
      ? 'Not configured · Settings → Connections'
      : 'Not configured · Log in to its CLI'
  }
  return null
}

/** True when the agent is installed and set up, so it can run. */
export function isAgentAvailable(agent: Pick<DetectedAgent, 'id' | 'installed' | 'authenticated'>): boolean {
  return getAgentUnavailableReason(agent) === null
}
