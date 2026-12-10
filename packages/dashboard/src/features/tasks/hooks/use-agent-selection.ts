'use client'

import { useMemo, useState } from 'react'
import type { AgentEffort, AgentModel, DetectedAgent } from '@dash-agent/shared'
import { getModelEffortLevels, resolveEffortForModel } from '../utils/agent-effort'

export interface AgentSelectionInitialValues {
  agentType?: string | null
  agentModel?: string | null
  agentEffort?: AgentEffort | null
}

export interface UseAgentSelectionOptions {
  /** Detected agents (from `useDetectedAgents`); only installed ones are selectable. */
  agents: DetectedAgent[] | undefined
  /** Preferred agent when nothing (valid) is selected, usually `settings.default_agent_type`. */
  defaultAgentType?: string | null
  /** Initial values, typically the last choice remembered in the task UI store. */
  initial?: AgentSelectionInitialValues
}

export interface AgentSelection {
  installedAgents: DetectedAgent[]
  /** Effective agent id ('' while agents are unknown and nothing was remembered). */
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
 * - unknown/uninstalled agent -> default agent (settings) or first installed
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
}: UseAgentSelectionOptions): AgentSelection {
  const [rawAgentType, setRawAgentType] = useState<string>(initial?.agentType ?? '')
  const [rawAgentModel, setRawAgentModel] = useState<string>(initial?.agentModel ?? '')
  const [rawAgentEffort, setRawAgentEffort] = useState<AgentEffort | null>(
    initial?.agentEffort ?? null
  )

  const installedAgents = useMemo(() => (agents ?? []).filter((a) => a.installed), [agents])

  // Until agents are known, keep the remembered id as-is (nothing is rendered yet anyway).
  const selectedAgent =
    installedAgents.find((a) => a.id === rawAgentType) ??
    installedAgents.find((a) => a.id === defaultAgentType) ??
    installedAgents[0]
  const agentType = selectedAgent?.id ?? rawAgentType

  const models = selectedAgent?.models ?? []
  const selectedModel = models.find((m) => m.id === rawAgentModel) ?? models[0]
  const agentModel = selectedModel?.id ?? (selectedAgent ? '' : rawAgentModel)

  const effortLevels = getModelEffortLevels(selectedModel)
  const agentEffort = resolveEffortForModel(rawAgentEffort, selectedModel)

  // Handlers ignore values that are not real options. Inside a <form>, Radix
  // Select mirrors its value into a hidden native <select> and dispatches a
  // `change` event; when the value changes in the same commit that mounts its
  // option (e.g. the model list swaps on agent change), the native select reads
  // '' and Radix calls onValueChange(''). Treating that as a user choice would
  // wipe the effort carry-over.
  const selectAgent = (nextAgentType: string) => {
    const nextAgent = installedAgents.find((a) => a.id === nextAgentType)
    if (!nextAgent) return
    const nextModel = nextAgent.models[0]
    setRawAgentType(nextAgent.id)
    setRawAgentModel(nextModel?.id ?? '')
    // Carry the visible effort over only if the new default model supports it
    setRawAgentEffort(resolveEffortForModel(agentEffort, nextModel))
  }

  const selectModel = (nextModelId: string) => {
    const nextModel = models.find((m) => m.id === nextModelId)
    if (!nextModel) return
    setRawAgentModel(nextModel.id)
    setRawAgentEffort(resolveEffortForModel(agentEffort, nextModel))
  }

  return {
    installedAgents,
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
