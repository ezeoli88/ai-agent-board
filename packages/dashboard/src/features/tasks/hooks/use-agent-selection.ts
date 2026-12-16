'use client'

import { useMemo, useState } from 'react'
import type { AgentEffort, AgentModel, DetectedAgent } from '@dash-agent/shared'
import { getModelEffortLevels, pickStartingModel, resolveEffortForModel } from '../utils/agent-effort'
import { isAgentAvailable } from '../utils/task-agents'

export interface AgentSelectionInitialValues {
  agentType?: string | null
  agentModel?: string | null
  agentEffort?: AgentEffort | null
}

export interface UseAgentSelectionOptions {
  /**
   * Detected agents (from `useDetectedAgents`); only installed and set up ones
   * are selectable (see `isAgentAvailable`).
   */
  agents: DetectedAgent[] | undefined
  /** Preferred agent when nothing (valid) is selected, usually `settings.default_agent_type`. */
  defaultAgentType?: string | null
  /** Initial values, typically the last choice remembered in the task UI store. */
  initial?: AgentSelectionInitialValues
  /**
   * The model and effort last used with each agent (`lastAgentChoices` in the
   * task UI store). Picking an agent preselects its entry; without one, the
   * agent's first model.
   */
  remembered?: Record<string, { model: string | null; effort: AgentEffort | null }>
}

export interface AgentSelection {
  /** Agents that can run: installed and set up. Only these can be selected. */
  availableAgents: DetectedAgent[]
  /** Agents that are not installed or not set up: listed, but not selectable. */
  unavailableAgents: DetectedAgent[]
  /**
   * Effective agent id, always an available one once agents are known: '' when
   * none is. While agents are unknown it is the remembered id ('' if none).
   */
  agentType: string
  /** Effective model id ('' when the agent exposes no models). */
  agentModel: string
  /** Effective effort; always valid for `selectedModel` (null = provider default). */
  agentEffort: AgentEffort | null
  selectedAgent: DetectedAgent | undefined
  models: AgentModel[]
  selectedModel: AgentModel | undefined
  /** Levels supported by the selected model; empty = hide the effort selector. */
  effortLevels: AgentEffort[]
  selectAgent: (agentType: string) => void
  selectModel: (agentModel: string) => void
  selectEffort: (agentEffort: AgentEffort | null) => void
}

/**
 * Local agent/model/effort selection for creation dialogs.
 *
 * Raw state keeps what the user (or the remembered preference) picked; the
 * returned values are *derived* and self-healing, so stale remembered values
 * never reach the UI or the payload:
 * - unknown agent, or one not installed or not set up -> default agent
 *   (settings) if it can run, else the first one that can, else none
 * - model not offered by the agent -> first model
 * - effort not supported by the model -> null ("Default")
 *
 * Deriving (instead of syncing with effects) also avoids clobbering the
 * remembered values before the agents query has resolved.
 */
export function useAgentSelection({
  agents,
  defaultAgentType,
  initial,
  remembered,
}: UseAgentSelectionOptions): AgentSelection {
  const [rawAgentType, setRawAgentType] = useState<string>(initial?.agentType ?? '')
  const [rawAgentModel, setRawAgentModel] = useState<string>(initial?.agentModel ?? '')
  const [rawAgentEffort, setRawAgentEffort] = useState<AgentEffort | null>(
    initial?.agentEffort ?? null
  )

  const availableAgents = useMemo(() => (agents ?? []).filter(isAgentAvailable), [agents])
  const unavailableAgents = useMemo(
    () => (agents ?? []).filter((a) => !isAgentAvailable(a)),
    [agents]
  )

  const selectedAgent =
    availableAgents.find((a) => a.id === rawAgentType) ??
    availableAgents.find((a) => a.id === defaultAgentType) ??
    availableAgents[0]
  // Until agents are known, keep the remembered id as-is (nothing is rendered yet anyway).
  // Once they are, an agent that can't run is never the selection, even if none can.
  const agentsKnown = agents !== undefined
  const agentType = selectedAgent?.id ?? (agentsKnown ? '' : rawAgentType)

  const models = selectedAgent?.models ?? []
  const selectedModel = models.find((m) => m.id === rawAgentModel) ?? models[0]
  const agentModel = selectedModel?.id ?? (agentsKnown ? '' : rawAgentModel)

  const effortLevels = getModelEffortLevels(selectedModel)
  const agentEffort = resolveEffortForModel(rawAgentEffort, selectedModel)

  // Handlers ignore values that are not real options. Inside a <form>, Radix
  // Select mirrors its value into a hidden native <select> and dispatches a
  // `change` event; when the value changes in the same commit that mounts its
  // option (e.g. the model list swaps on agent change), the native select reads
  // '' and Radix calls onValueChange(''). Treating that as a user choice would
  // wipe the effort carry-over.
  const selectAgent = (nextAgentType: string) => {
    const nextAgent = availableAgents.find((a) => a.id === nextAgentType)
    if (!nextAgent) return
    // The agent's last used model and effort; else its first model, carrying the
    // visible effort over only if that model supports it
    const start = pickStartingModel(nextAgent.models, remembered?.[nextAgent.id], agentEffort)
    setRawAgentType(nextAgent.id)
    setRawAgentModel(start.model?.id ?? '')
    setRawAgentEffort(start.effort)
  }

  const selectModel = (nextModelId: string) => {
    const nextModel = models.find((m) => m.id === nextModelId)
    if (!nextModel) return
    setRawAgentModel(nextModel.id)
    setRawAgentEffort(resolveEffortForModel(agentEffort, nextModel))
  }

  return {
    availableAgents,
    unavailableAgents,
    agentType,
    agentModel,
    agentEffort,
    selectedAgent,
    models,
    selectedModel,
    effortLevels,
    selectAgent,
    selectModel,
    selectEffort: setRawAgentEffort,
  }
}
