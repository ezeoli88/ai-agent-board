import { SPEC_AGENT_TYPES, type SpecAgentType } from '../types'

/**
 * True for the agents a spec can run with: the ones the CLI can keep read-only.
 * MiniMax and OpenRouter are not offered, and the server rejects them for specs.
 */
export function isSpecAgentType(id: string | null | undefined): id is SpecAgentType {
  return !!id && (SPEC_AGENT_TYPES as readonly string[]).includes(id)
}
