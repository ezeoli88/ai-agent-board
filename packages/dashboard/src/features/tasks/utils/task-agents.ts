import type { AgentType } from '@dash-agent/shared'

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
