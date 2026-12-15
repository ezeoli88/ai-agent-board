import { AGENT_EFFORTS, type AgentEffort, type AgentModel } from '@dash-agent/shared'

/**
 * Human-readable labels for every effort level in the shared vocabulary.
 */
export const AGENT_EFFORT_LABELS: Record<AgentEffort, string> = {
  minimal: 'Minimal',
  low: 'Low',
  medium: 'Medium',
  high: 'High',
  xhigh: 'Extra high',
  max: 'Max',
  ultra: 'Ultra',
}

/**
 * Sentinel used as the Radix Select value for the "Default" option.
 * Radix reserves the empty string, and `null` is not a valid item value.
 */
export const DEFAULT_EFFORT_VALUE = 'default'

export function isAgentEffort(value: unknown): value is AgentEffort {
  return typeof value === 'string' && (AGENT_EFFORTS as readonly string[]).includes(value)
}

/**
 * Label for a stored effort. Values outside the known vocabulary (e.g. written
 * by a newer server) fall back to the raw string instead of disappearing.
 */
export function getEffortLabel(effort: string): string {
  return isAgentEffort(effort) ? AGENT_EFFORT_LABELS[effort] : effort
}

/**
 * Effort levels a model supports, in the order the server sent them (low -> high).
 * Unknown values are dropped so callers only ever deal with the shared vocabulary.
 * An empty array means the effort selector must be hidden for this model.
 */
export function getModelEffortLevels(model: AgentModel | null | undefined): AgentEffort[] {
  return (model?.effort_levels ?? []).filter(isAgentEffort)
}

/**
 * Returns `effort` if the model supports it, otherwise `null` ("Default").
 * Used to self-heal remembered/stored efforts after a model change.
 */
export function resolveEffortForModel(
  effort: string | null | undefined,
  model: AgentModel | null | undefined
): AgentEffort | null {
  if (!effort) return null
  return getModelEffortLevels(model).find((level) => level === effort) ?? null
}

/**
 * Label for the "Default" option, e.g. "Default (Medium)" when the provider
 * reports its default effort for the model.
 */
export function getDefaultEffortLabel(model: AgentModel | null | undefined): string {
  const defaultEffort = model?.default_effort
  return defaultEffort ? `Default (${getEffortLabel(defaultEffort)})` : 'Default'
}

/**
 * The model and effort to start with when an agent is picked.
 *
 * The ones last used with that agent, if it still offers the model (a remembered
 * effort the model does not support becomes "Default"). Otherwise the agent's
 * first model, keeping `carryEffort` (the effort on screen) only if that model
 * supports it.
 */
export function pickStartingModel(
  models: readonly AgentModel[],
  remembered: { model: string | null; effort: AgentEffort | null } | undefined,
  carryEffort: AgentEffort | null
): { model: AgentModel | undefined; effort: AgentEffort | null } {
  const rememberedModel = remembered?.model ? models.find((m) => m.id === remembered.model) : undefined
  if (rememberedModel) {
    return { model: rememberedModel, effort: resolveEffortForModel(remembered?.effort, rememberedModel) }
  }
  const firstModel = models[0]
  return { model: firstModel, effort: resolveEffortForModel(carryEffort, firstModel) }
}
