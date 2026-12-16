'use client'

import { useMemo, useState } from 'react'
import { Loader2, Play, Plus } from 'lucide-react'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { Button } from '@/components/ui/button'
import { Textarea } from '@/components/ui/textarea'
import { Label } from '@/components/ui/label'
import { useQueryClient } from '@tanstack/react-query'
import { toast } from 'sonner'
import { useTaskUIStore } from '../stores/task-ui-store'
import { useCreateTask } from '../hooks/use-create-task'
import { invalidateTask } from '../hooks/invalidate-task'
import { tasksApi } from '@/lib/api-client'
import { useRepoStore } from '@/features/repos/stores/repo-store'
import { useDetectedAgents } from '@/features/setup/hooks/use-detected-agents'
import { useSettings } from '@/features/setup/hooks/use-settings'
import type { CreateTaskInput } from '../types'
import { useAgentSelection } from '../hooks/use-agent-selection'
import { isTaskAgentType } from '../utils/task-agents'
import { AgentConfigFields } from './agent-config-fields'

export function CreateTaskDialog() {
  const { isCreateModalOpen, closeCreateModal } = useTaskUIStore()
  const openDrawer = useTaskUIStore((state) => state.openDrawer)
  const createTaskMutation = useCreateTask()
  const queryClient = useQueryClient()
  const { selectedRepoId, selectedRepo } = useRepoStore()
  const { data: agents } = useDetectedAgents()
  const { data: settings } = useSettings()

  const [userInput, setUserInput] = useState('')
  const lastAgentType = useTaskUIStore((state) => state.lastAgentType)
  const lastAgentModel = useTaskUIStore((state) => state.lastAgentModel)
  const lastAgentEffort = useTaskUIStore((state) => state.lastAgentEffort)
  const setLastAgent = useTaskUIStore((state) => state.setLastAgent)
  const lastAgentChoices = useTaskUIStore((state) => state.lastAgentChoices)
  const [isExecuting, setIsExecuting] = useState(false)

  // Agent / model / effort selection, seeded with the last remembered choice.
  // Stale remembered values self-heal (see useAgentSelection). Only the agents
  // that can run tasks are offered: a remembered or default OpenRouter is
  // dropped (with its model and effort), even before the agents load. Agents
  // that are not installed or not set up are listed but can't be chosen, and
  // neither the Settings default nor the remembered choice starts from one.
  const taskAgents = useMemo(() => agents?.filter((a) => isTaskAgentType(a.id)), [agents])
  const settingsDefaultAgent = settings?.default_agent_type
  const agentSelection = useAgentSelection({
    agents: taskAgents,
    defaultAgentType: isTaskAgentType(settingsDefaultAgent) ? settingsDefaultAgent : null,
    initial: isTaskAgentType(lastAgentType)
      ? { agentType: lastAgentType, agentModel: lastAgentModel, agentEffort: lastAgentEffort }
      : undefined,
    remembered: lastAgentChoices,
  })
  const { agentType, agentModel, agentEffort } = agentSelection
  // Agents are listed, but none can run: the task would only fail to start.
  // (With none listed at all, the server picks the agent, as before.)
  const noAgentCanRun =
    agentSelection.availableAgents.length === 0 && agentSelection.unavailableAgents.length > 0

  const buildTaskPayload = (): CreateTaskInput => ({
    repository_id: selectedRepoId!,
    user_input: userInput.trim(),
    title: userInput.trim().slice(0, 100),
    description: userInput.trim(),
    repo_url: selectedRepo?.url || '',
    target_branch: selectedRepo?.default_branch || 'main',
    context_files: [] as string[],
    ...(agentType ? { agent_type: agentType as CreateTaskInput['agent_type'] } : {}),
    ...(agentModel ? { agent_model: agentModel } : {}),
    // Sent explicitly (null = "Default") whenever an agent is chosen
    ...(agentType ? { agent_effort: agentEffort } : {}),
  })

  const rememberAgentChoice = () => {
    if (agentType) {
      setLastAgent(agentType, agentModel || null, agentEffort)
    }
  }

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault()

    if (!selectedRepoId || !selectedRepo) {
      toast.error('No repository selected. Please select a repository first.')
      return
    }
    if (noAgentCanRun) return // The reason is under the agent fields

    try {
      await createTaskMutation.mutateAsync(buildTaskPayload())

      rememberAgentChoice()

      toast.success("Task created", {
        description: "The task is ready to execute.",
      });

      closeCreateModal()
      setUserInput('')
    } catch (error) {
      console.error('Failed to create task:', error)
      toast.error('Failed to create task', {
        description: error instanceof Error ? error.message : 'An unexpected error occurred',
      })
    }
  }

  const handleCreateAndExecute = async (e: React.FormEvent) => {
    e.preventDefault();

    if (!selectedRepoId || !selectedRepo) {
      toast.error("No repository selected. Please select a repository first.");
      return;
    }
    if (noAgentCanRun) return; // The reason is under the agent fields

    setIsExecuting(true);
    try {
      const task = await createTaskMutation.mutateAsync(buildTaskPayload());

      rememberAgentChoice();

      // Start the task immediately (draft tasks need /start, not /execute)
      await tasksApi.start(task.id);

      // So the board shows the new status: gathered with the creation's own refresh and the
      // server's events for this change, it refetches once
      await invalidateTask(queryClient, task.id);

      toast.success("Task created and executing", {
        description: "The agent is now working on your task.",
      });

      closeCreateModal();
      setUserInput("");

      // Open the task drawer so the user can follow progress
      openDrawer(task.id);
    } catch (error) {
      console.error("Failed to create & execute task:", error);
      toast.error("Failed to create & execute task", {
        description: error instanceof Error ? error.message : "An unexpected error occurred",
      });
    } finally {
      setIsExecuting(false);
    }
  };

  const handleOpenChange = (open: boolean) => {
    if (!open && !createTaskMutation.isPending && !isExecuting) {
      closeCreateModal()
      setUserInput('')
    }
  }

  const isSubmitting = createTaskMutation.isPending || isExecuting
  const cannotSubmit = !selectedRepoId || !userInput.trim() || isSubmitting || noAgentCanRun
  const noAgentMessageId = 'create-task-no-agent'

  return (
    <Dialog open={isCreateModalOpen} onOpenChange={handleOpenChange}>
      <DialogContent className="sm:max-w-[500px] overflow-hidden">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <Plus className="h-5 w-5 text-primary" />
            New Task
          </DialogTitle>
          <DialogDescription>
            Describe what you need. The task will be created and you can start execution when ready.
          </DialogDescription>
        </DialogHeader>

        <form onSubmit={handleSubmit} className="space-y-6 pt-2">
          {/* User Input */}
          <div className="space-y-2">
            <Label htmlFor="user-input">What do you need?</Label>
            <Textarea
              id="user-input"
              value={userInput}
              onChange={(e) => setUserInput(e.target.value)}
              placeholder="e.g., Add a date filter to the transactions list"
              className="min-h-[120px] resize-none"
              disabled={isSubmitting}
            />
            <p className="text-xs text-muted-foreground">
              The more detailed your description, the better the implementation. Include specific files, expected behavior, and edge cases if possible.
            </p>
          </div>

          {/* Agent, Model & Effort (hidden while empty, so no agent listed adds no gap) */}
          <div className="space-y-2 empty:hidden">
            <AgentConfigFields selection={agentSelection} idPrefix="" disabled={isSubmitting} />
            {noAgentCanRun && (
              <p id={noAgentMessageId} className="text-xs text-destructive">
                No agent can run tasks yet. Set one up as the Agent list shows.
              </p>
            )}
          </div>

          {/* Actions */}
          <div className="flex justify-end gap-3">
            <Button
              type="button"
              variant="ghost"
              onClick={() => handleOpenChange(false)}
              disabled={isSubmitting}
            >
              Cancel
            </Button>
            <Button
              type="submit"
              variant="outline"
              disabled={cannotSubmit}
              aria-describedby={noAgentCanRun ? noAgentMessageId : undefined}
            >
              {createTaskMutation.isPending && !isExecuting ? (
                <>
                  <Loader2 className="h-4 w-4 mr-2 animate-spin" />
                  Creating...
                </>
              ) : (
                <>
                  <Plus className="h-4 w-4 mr-2" />
                  Create Task
                </>
              )}
            </Button>
            <Button
              type="button"
              disabled={cannotSubmit}
              aria-describedby={noAgentCanRun ? noAgentMessageId : undefined}
              onClick={handleCreateAndExecute}
            >
              {isExecuting ? (
                <>
                  <Loader2 className="h-4 w-4 mr-2 animate-spin" />
                  Creating & executing...
                </>
              ) : (
                <>
                  <Play className="h-4 w-4 mr-2" />
                  Create & Execute
                </>
              )}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  )
}
