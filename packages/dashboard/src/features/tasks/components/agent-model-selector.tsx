'use client'

import { useId } from 'react'
import { Terminal, Loader2, Gauge } from 'lucide-react'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectLabel,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select'
import { cn } from '@/lib/utils'
import { toast } from 'sonner'
import { useDetectedAgents } from '@/features/setup/hooks/use-detected-agents'
import { useSettings } from '@/features/setup/hooks/use-settings'
import { getAgentDisplayInfo, getAgentLabel } from '../utils/agent-display'
import { getModelEffortLevels, pickStartingModel, resolveEffortForModel } from '../utils/agent-effort'
import { getAgentUnavailableReason, isAgentAvailable, isTaskAgentType, type TaskAgentType } from '../utils/task-agents'
import { isTerminalStatus, isActiveStatus } from '../types'
import { useUpdateTask } from '../hooks/use-update-task'
import { useTaskUIStore } from '../stores/task-ui-store'
import { AgentEffortSelect, AgentNotice, AgentOption } from './agent-effort-select'
import type { Task } from '../types'
import type { AgentEffort, AgentType, UpdateTaskInput } from '@dash-agent/shared'

interface AgentModelSelectorProps {
  task: Task
  variant?: 'full' | 'compact'
}

type ConfigField = 'agent' | 'model' | 'effort'

const SUCCESS_MESSAGES: Record<ConfigField, string> = {
  agent: 'Agent updated',
  model: 'Model updated',
  effort: 'Effort updated',
}

export function AgentModelSelector({ task, variant = 'full' }: AgentModelSelectorProps) {
  const { data: agents, isLoading: agentsLoading } = useDetectedAgents()
  const { data: settings } = useSettings()
  const updateTaskMutation = useUpdateTask(task.id)
  const setLastAgent = useTaskUIStore((state) => state.setLastAgent)
  const lastAgentChoices = useTaskUIStore((state) => state.lastAgentChoices)
  const fieldId = useId()
  const agentFieldId = `${fieldId}-agent`
  const modelFieldId = `${fieldId}-model`
  const effortFieldId = `${fieldId}-effort`
  const noticeId = `${fieldId}-notice`
  const unavailableNoticeId = `${fieldId}-unavailable`

  // Determine if the selector should be editable
  const isEditable = (!isTerminalStatus(task.status) || task.status === 'failed') && !isActiveStatus(task.status)

  // Agents that can run tasks (OpenRouter is detected but can't). The ones not
  // installed or not set up are listed after the others, but can't be chosen.
  const taskAgents = (agents ?? []).filter((a) => isTaskAgentType(a.id))
  const availableAgents = taskAgents.filter(isAgentAvailable)
  const unavailableAgents = taskAgents.filter((a) => !isAgentAvailable(a))

  // Current values from the task (null means "use default")
  const currentAgentType = task.agent_type ?? ''
  const currentAgentModel = task.agent_model ?? ''
  const currentAgentEffort: AgentEffort | null = task.agent_effort ?? null

  // Get display info for the current agent
  const agentInfo = getAgentDisplayInfo(task.agent_type)
  const agentLabel = getAgentLabel(task.agent_type, task.agent_model, task.agent_effort)

  // The agent a task on "Default" runs with, as the server picks it
  // (`task_agent_for_run` in its `agent_validation`): the default agent in
  // Settings with its model, or Claude Code when Settings has none or one that
  // can't run tasks. It is named even when it can't run, because the server
  // still runs it and the task fails.
  const settingsDefaultAgent = settings?.default_agent_type
  const defaultFromSettings = isTaskAgentType(settingsDefaultAgent)
  const defaultAgentType: TaskAgentType = defaultFromSettings ? settingsDefaultAgent : 'claude-code'
  const defaultAgentInfo = getAgentDisplayInfo(defaultAgentType)
  const defaultAgentName = defaultAgentInfo?.name ?? defaultAgentType
  const defaultAgentModel = defaultFromSettings ? settings?.default_agent_model : null
  const defaultAgentLabel = `${defaultAgentName}${defaultAgentModel ? ' / ' + defaultAgentModel : ''}`
  // Why the default agent can't run, once the agents are known (not when they failed to load)
  const defaultAgentData = taskAgents.find((a) => a.id === defaultAgentType)
  const defaultAgentReason =
    agents === undefined ? null : defaultAgentData ? getAgentUnavailableReason(defaultAgentData) : 'Not installed'

  // The detected data of the task's agent, whether or not it can run; its models
  // are listed either way
  const selectedAgentData = taskAgents.find((a) => a.id === currentAgentType)
  const availableModels = selectedAgentData?.models ?? []
  const displayedModelId = currentAgentModel || availableModels[0]?.id || ''
  const selectedModel = availableModels.find((m) => m.id === displayedModelId)

  // Stored values that the detected-agents list no longer offers (renamed/removed
  // models, undetected CLIs, OpenRouter). They are rendered as extra options so the
  // selects show the raw stored id instead of a blank trigger.
  const isStaleAgent = currentAgentType !== '' && !selectedAgentData
  const isStaleModel = currentAgentModel !== '' && !selectedModel
  const staleAgentReason = isTaskAgentType(currentAgentType) ? 'Not installed' : "Can't run tasks"

  // Why the task's agent can't run, once the agents are known (not when they failed to load)
  const currentAgentReason =
    agents === undefined || currentAgentType === ''
      ? null
      : selectedAgentData
        ? getAgentUnavailableReason(selectedAgentData)
        : staleAgentReason
  const currentAgentName = agentInfo?.name ?? currentAgentType
  // A task on "Default" whose default agent can't run fails the same way
  const usesUnavailableDefault = currentAgentType === '' && defaultAgentReason !== null
  const unavailableNotice = currentAgentReason
    ? `${currentAgentName}: ${currentAgentReason}. Choose another agent to run this task.`
    : usesUnavailableDefault
      ? `${defaultAgentName}, the default agent in Settings: ${defaultAgentReason}. Choose another agent to run this task.`
      : null

  const showModelSelect = currentAgentType !== '' && (availableModels.length > 0 || isStaleModel)
  // Also shown when a stored effort exists but the model has no levels, so it can be reset.
  const showEffortSelect =
    currentAgentType !== '' && (getModelEffortLevels(selectedModel).length > 0 || currentAgentEffort !== null)
  const agentNotice = selectedAgentData?.notice
  const agentDescribedBy =
    [unavailableNotice && unavailableNoticeId, agentNotice && noticeId].filter(Boolean).join(' ') || undefined
  // A task's agent that can't run: the trigger names it, and the reason its
  // option carries goes in the notice under the selects instead.
  // `undefined` lets Radix show the chosen option's text, as usual.
  const agentTriggerLabel = currentAgentReason ? (
    <>
      {agentInfo?.icon} {currentAgentName}
    </>
  ) : usesUnavailableDefault ? (
    `Default (${defaultAgentLabel})`
  ) : undefined

  /** Persists an agent config change; resolves to whether it succeeded. */
  async function updateAgentConfig(input: UpdateTaskInput, field: ConfigField): Promise<boolean> {
    try {
      await updateTaskMutation.mutateAsync(input)
      toast.success(SUCCESS_MESSAGES[field])
      return true
    } catch (error) {
      console.error(`Failed to update ${field}:`, error)
      toast.error(`Failed to update ${field}`, {
        description: error instanceof Error ? error.message : 'An unexpected error occurred',
      })
      return false
    }
  }

  // Handle agent type change
  async function handleAgentTypeChange(value: string) {
    if (value === 'default') {
      await updateAgentConfig({ agent_type: null, agent_model: null, agent_effort: null }, 'agent')
      return
    }

    // Ignore values that are not real options (e.g. the stale "not installed" item,
    // an agent that can't run, or a '' from Radix's hidden native <select>; see useAgentSelection)
    const newAgentData = availableAgents.find((a) => a.id === value)
    if (!newAgentData) return

    // Switch to the model and effort last used with the new agent; else its first
    // model, keeping the effort only if that model supports it
    const start = pickStartingModel(newAgentData.models, lastAgentChoices[value], currentAgentEffort)
    const newModelId = start.model?.id ?? null
    const newEffort = start.effort

    const ok = await updateAgentConfig(
      { agent_type: value as AgentType, agent_model: newModelId, agent_effort: newEffort },
      'agent'
    )
    if (ok) setLastAgent(value, newModelId, newEffort)
  }

  // Handle model change
  async function handleModelChange(value: string) {
    const newModel = availableModels.find((m) => m.id === value)
    if (!newModel) return
    const newEffort = resolveEffortForModel(currentAgentEffort, newModel)

    const ok = await updateAgentConfig({ agent_model: value, agent_effort: newEffort }, 'model')
    if (ok) setLastAgent(currentAgentType, value, newEffort)
  }

  // Handle effort change
  async function handleEffortChange(value: AgentEffort | null) {
    const ok = await updateAgentConfig({ agent_effort: value }, 'effort')
    if (ok) setLastAgent(currentAgentType, displayedModelId || null, value)
  }

  const isCompact = variant === 'compact'
  const isPending = updateTaskMutation.isPending

  // --- Read-only display when not editable ---
  if (!isEditable) {
    if (isCompact) {
      return (
        <div className="flex items-center gap-2">
          <Terminal className="h-3.5 w-3.5 text-muted-foreground flex-shrink-0" />
          {agentInfo ? (
            <span
              className={cn(
                'inline-flex items-center gap-1.5 rounded-full px-2 py-0.5 text-xs font-medium',
                agentInfo.colorClasses.bg,
                agentInfo.colorClasses.text
              )}
            >
              {agentInfo.icon} {agentLabel}
            </span>
          ) : (
            <span className="text-xs text-muted-foreground">
              Default ({defaultAgentLabel})
            </span>
          )}
        </div>
      )
    }

    return (
      <Card>
        <CardHeader className="pb-3">
          <CardTitle className="flex items-center gap-2 text-lg">
            <Terminal className="h-5 w-5" />
            Agent / Model
          </CardTitle>
        </CardHeader>
        <CardContent>
          <div className="flex items-center gap-2">
            {agentInfo ? (
              <span
                className={cn(
                  'inline-flex items-center gap-1.5 rounded-full px-2.5 py-1 text-sm font-medium',
                  agentInfo.colorClasses.bg,
                  agentInfo.colorClasses.text
                )}
              >
                {agentInfo.icon} {agentLabel}
              </span>
            ) : (
              <span className="text-sm text-muted-foreground">
                Default ({defaultAgentLabel})
              </span>
            )}
          </div>
          <p className="text-xs text-muted-foreground mt-2">
            Agent cannot be changed while the task is active or completed.
          </p>
        </CardContent>
      </Card>
    )
  }

  // --- Loading state ---
  if (agentsLoading) {
    if (isCompact) {
      return (
        <div className="flex items-center gap-2 text-xs text-muted-foreground">
          <Loader2 className="size-3.5 animate-spin" />
          Loading agents...
        </div>
      )
    }

    return (
      <Card>
        <CardHeader className="pb-3">
          <CardTitle className="flex items-center gap-2 text-lg">
            <Terminal className="h-5 w-5" />
            Agent / Model
          </CardTitle>
        </CardHeader>
        <CardContent>
          <div className="flex items-center gap-2 text-sm text-muted-foreground">
            <Loader2 className="size-4 animate-spin" />
            Loading agents...
          </div>
        </CardContent>
      </Card>
    )
  }

  // Shared option lists (identical in both editable variants)
  const agentOptions = (
    <>
      <SelectItem
        value="default"
        disabled={defaultAgentReason !== null}
        className={defaultAgentReason ? 'text-muted-foreground data-[disabled]:opacity-100' : undefined}
      >
        Default ({defaultAgentLabel})
        {defaultAgentReason && <span className="text-xs">{defaultAgentReason}</span>}
      </SelectItem>
      {[...availableAgents, ...unavailableAgents].map((agent) => (
        <AgentOption key={agent.id} agent={agent} />
      ))}
      {isStaleAgent && (
        <SelectGroup>
          <SelectLabel>{staleAgentReason}</SelectLabel>
          <SelectItem value={currentAgentType}>
            {agentInfo?.icon} {agentInfo?.name ?? currentAgentType}
          </SelectItem>
        </SelectGroup>
      )}
    </>
  )

  const renderModelOptions = (withDescription: boolean) => (
    <>
      {availableModels.map((model) => (
        <SelectItem key={model.id} value={model.id}>
          {model.name}
          {withDescription && model.description && (
            <span className="ml-1 text-muted-foreground">
              - {model.description}
            </span>
          )}
        </SelectItem>
      ))}
      {isStaleModel && (
        <SelectGroup>
          <SelectLabel>Not in current model list</SelectLabel>
          <SelectItem value={currentAgentModel}>{currentAgentModel}</SelectItem>
        </SelectGroup>
      )}
    </>
  )

  // --- Compact editable variant ---
  if (isCompact) {
    return (
      <div className="space-y-2">
        <div className="grid grid-cols-[auto_minmax(0,1fr)_minmax(0,1fr)] items-center gap-x-3 gap-y-2">
          <div className="flex items-center gap-1.5">
            <Terminal className="h-3.5 w-3.5 text-muted-foreground" aria-hidden="true" />
            <label htmlFor={agentFieldId} className="text-xs font-medium text-muted-foreground">
              Agent
            </label>
            {isPending && (
              <Loader2 className="size-3 animate-spin text-muted-foreground" aria-label="Saving" />
            )}
          </div>
          <Select
            value={currentAgentType || 'default'}
            onValueChange={handleAgentTypeChange}
            disabled={isPending}
          >
            <SelectTrigger
              id={agentFieldId}
              className={cn('h-8 text-xs w-full', !showModelSelect && 'col-span-2')}
              aria-describedby={agentDescribedBy}
            >
              <SelectValue placeholder="Select agent">{agentTriggerLabel}</SelectValue>
            </SelectTrigger>
            <SelectContent position="popper" side="bottom" avoidCollisions collisionPadding={8}>
              {agentOptions}
            </SelectContent>
          </Select>

          {showModelSelect && (
            <Select
              value={displayedModelId}
              onValueChange={handleModelChange}
              disabled={isPending}
            >
              <SelectTrigger className="h-8 text-xs w-full" aria-label="Model">
                <SelectValue placeholder="Model" />
              </SelectTrigger>
              <SelectContent position="popper" side="bottom" avoidCollisions collisionPadding={8}>
                {renderModelOptions(false)}
              </SelectContent>
            </Select>
          )}

          {showEffortSelect && (
            <>
              <div className="flex items-center gap-1.5">
                <Gauge className="h-3.5 w-3.5 text-muted-foreground" aria-hidden="true" />
                <label htmlFor={effortFieldId} className="text-xs font-medium text-muted-foreground">
                  Effort
                </label>
              </div>
              <AgentEffortSelect
                id={effortFieldId}
                model={selectedModel}
                value={currentAgentEffort}
                onValueChange={handleEffortChange}
                disabled={isPending}
                triggerClassName="h-8 text-xs"
              />
            </>
          )}
        </div>
        <AgentNotice id={unavailableNoticeId} notice={unavailableNotice} />
        <AgentNotice id={noticeId} notice={agentNotice} />
      </div>
    )
  }

  // --- Full editable variant (default) ---
  return (
    <Card>
      <CardHeader className="pb-3">
        <CardTitle className="flex items-center gap-2 text-lg">
          <Terminal className="h-5 w-5" />
          Agent / Model
          {isPending && (
            <Loader2 className="size-4 animate-spin text-muted-foreground" aria-label="Saving" />
          )}
        </CardTitle>
      </CardHeader>
      <CardContent className="space-y-3">
        <div className="grid gap-4 sm:grid-cols-2">
          {/* Agent Type Selector */}
          <div className="space-y-1.5">
            <label htmlFor={agentFieldId} className="text-sm font-medium text-muted-foreground">
              Agent
            </label>
            <Select
              value={currentAgentType || 'default'}
              onValueChange={handleAgentTypeChange}
              disabled={isPending}
            >
              <SelectTrigger
                id={agentFieldId}
                className="w-full"
                aria-describedby={agentDescribedBy}
              >
                <SelectValue placeholder="Select agent">{agentTriggerLabel}</SelectValue>
              </SelectTrigger>
              <SelectContent>{agentOptions}</SelectContent>
            </Select>
          </div>

          {/* Model Selector -- only shown when a specific agent is selected */}
          {showModelSelect && (
            <div className="space-y-1.5">
              <label htmlFor={modelFieldId} className="text-sm font-medium text-muted-foreground">
                Model
              </label>
              <Select
                value={displayedModelId}
                onValueChange={handleModelChange}
                disabled={isPending}
              >
                <SelectTrigger id={modelFieldId} className="w-full">
                  <SelectValue placeholder="Select model" />
                </SelectTrigger>
                <SelectContent>{renderModelOptions(true)}</SelectContent>
              </Select>
            </div>
          )}

          {/* Effort Selector -- only for models that expose effort levels */}
          {showEffortSelect && (
            <div className="space-y-1.5">
              <label htmlFor={effortFieldId} className="text-sm font-medium text-muted-foreground">
                Effort
              </label>
              <AgentEffortSelect
                id={effortFieldId}
                model={selectedModel}
                value={currentAgentEffort}
                onValueChange={handleEffortChange}
                disabled={isPending}
              />
            </div>
          )}
        </div>
        <AgentNotice id={unavailableNoticeId} notice={unavailableNotice} />
        <AgentNotice id={noticeId} notice={agentNotice} />
      </CardContent>
    </Card>
  )
}
