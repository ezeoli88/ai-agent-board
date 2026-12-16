'use client'

import { useId } from 'react'
import { Label } from '@/components/ui/label'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select'
import { cn } from '@/lib/utils'
import type { AgentSelection } from '../hooks/use-agent-selection'
import { AgentEffortSelect, AgentNotice, AgentOption } from './agent-effort-select'

export interface AgentConfigFieldsProps {
  /** State + actions returned by `useAgentSelection`. */
  selection: AgentSelection
  /** Prefix for element ids, keeps ids unique when several dialogs are mounted. */
  idPrefix: string
  disabled?: boolean
}

/**
 * Agent / Model / Effort fields for creation dialogs.
 *
 * Layout: two columns. Agent and Model share the first row; Effort (only for
 * models that expose `effort_levels`) takes the first column of the second row,
 * so long model names are never squeezed by a third column in a 500px dialog.
 * The agent's `notice`, if any, is shown underneath. Agents that are not
 * installed or not set up are listed after the others, disabled, with the reason.
 */
export function AgentConfigFields({ selection, idPrefix, disabled }: AgentConfigFieldsProps) {
  const noticeId = useId()
  const {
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
    selectEffort,
  } = selection

  if (availableAgents.length === 0 && unavailableAgents.length === 0) return null

  const hasModels = models.length > 0
  const notice = selectedAgent?.notice

  return (
    <div className="space-y-2">
      <div className="grid grid-cols-2 gap-3">
        <div className={cn('space-y-1.5', !hasModels && 'col-span-2')}>
          <Label htmlFor={`${idPrefix}agent-select`} className="text-sm">
            Agent
          </Label>
          <Select value={agentType} onValueChange={selectAgent} disabled={disabled}>
            <SelectTrigger
              id={`${idPrefix}agent-select`}
              className="w-full"
              aria-describedby={notice ? noticeId : undefined}
            >
              {/* The placeholder shows only when none of the agents can run */}
              <SelectValue placeholder="None available" />
            </SelectTrigger>
            <SelectContent>
              {[...availableAgents, ...unavailableAgents].map((agent) => (
                <AgentOption key={agent.id} agent={agent} />
              ))}
            </SelectContent>
          </Select>
        </div>

        {hasModels && (
          <div className="space-y-1.5">
            <Label htmlFor={`${idPrefix}model-select`} className="text-sm">
              Model
            </Label>
            <Select value={agentModel} onValueChange={selectModel} disabled={disabled}>
              <SelectTrigger id={`${idPrefix}model-select`} className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {models.map((model) => (
                  <SelectItem key={model.id} value={model.id}>
                    {model.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
        )}

        {effortLevels.length > 0 && (
          <div className="space-y-1.5">
            <Label htmlFor={`${idPrefix}effort-select`} className="text-sm">
              Effort
            </Label>
            <AgentEffortSelect
              id={`${idPrefix}effort-select`}
              model={selectedModel}
              value={agentEffort}
              onValueChange={selectEffort}
              disabled={disabled}
            />
          </div>
        )}
      </div>

      <AgentNotice id={noticeId} notice={notice} />
    </div>
  )
}
