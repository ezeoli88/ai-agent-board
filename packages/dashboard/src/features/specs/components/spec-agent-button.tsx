'use client'

import { useMemo, useState } from 'react'
import { Loader2, Pencil } from 'lucide-react'
import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
} from '@/components/ui/dialog'
import { useDetectedAgents } from '@/features/setup/hooks/use-detected-agents'
import { AgentConfigFields } from '@/features/tasks/components/agent-config-fields'
import { useAgentSelection } from '@/features/tasks/hooks/use-agent-selection'
import { useTaskUIStore } from '@/features/tasks/stores/task-ui-store'
import { getAgentDisplayInfo, getAgentLabel } from '@/features/tasks/utils/agent-display'
import { useUpdateSpec } from '../hooks/use-spec-mutations'
import { isSpecAgentType } from '../lib/spec-agents'
import type { Spec, SpecAgentType, UpdateSpecInput } from '../types'

/** The server runs a spec that has no agent with Claude Code. */
const DEFAULT_SPEC_AGENT: SpecAgentType = 'claude-code'

type SpecAgentConfig = Required<Pick<UpdateSpecInput, 'agent_type' | 'agent_model' | 'agent_effort'>>

export interface SpecAgentButtonProps {
  spec: Spec
}

/**
 * The agent, model and effort the spec runs with. Clicking it changes them.
 *
 * Every run reads them from the spec, so a change applies from the next run.
 * Once coding starts (`sent`, `closed`) the server refuses it, because the
 * tasks were created with the spec's agent: it is plain text then.
 */
export function SpecAgentButton({ spec }: SpecAgentButtonProps) {
  const agentType = spec.agent_type ?? DEFAULT_SPEC_AGENT
  const label = getAgentLabel(agentType, spec.agent_model, spec.agent_effort) ?? agentType
  const isLocked = spec.stage === 'sent' || spec.stage === 'closed'
  const content = (
    <>
      <span aria-hidden="true" className="flex shrink-0">
        {getAgentDisplayInfo(agentType)?.icon}
      </span>
      <span className="truncate">{label}</span>
    </>
  )

  // The title sits on the wrapper: a disabled button gets no pointer events.
  return (
    <div className="w-fit max-w-full" title={label}>
      {isLocked ? (
        <p className="flex items-center gap-1.5 text-xs text-muted-foreground">
          <span className="sr-only">Agent:</span>
          {content}
        </p>
      ) : (
        <ChangeAgentDialog spec={spec}>
          <Button
            variant="outline"
            size="xs"
            className="max-w-full"
            aria-label={`Change agent: ${label}`}
            disabled={spec.status === 'generating'}
          >
            {content}
            <Pencil className="text-muted-foreground" aria-hidden="true" />
          </Button>
        </ChangeAgentDialog>
      )}
    </div>
  )
}

/** The dialog that changes the agent; `children` is the button that opens it. */
function ChangeAgentDialog({ spec, children }: { spec: Spec; children: React.ReactNode }) {
  const [isOpen, setIsOpen] = useState(false)
  const updateSpec = useUpdateSpec()
  const setLastAgent = useTaskUIStore((state) => state.setLastAgent)

  const handleSave = async (config: SpecAgentConfig) => {
    try {
      await updateSpec.mutateAsync({ id: spec.id, input: config })
      setLastAgent(config.agent_type, config.agent_model, config.agent_effort)
      toast.success('Agent updated')
      setIsOpen(false)
    } catch (error) {
      console.error('Failed to update agent:', error)
      toast.error('Failed to update agent', {
        description: error instanceof Error ? error.message : 'An unexpected error occurred',
      })
    }
  }

  return (
    <Dialog open={isOpen} onOpenChange={(open) => !updateSpec.isPending && setIsOpen(open)}>
      <DialogTrigger asChild>{children}</DialogTrigger>
      <DialogContent className="sm:max-w-[500px]">
        <DialogHeader>
          <DialogTitle>Change agent</DialogTitle>
          <DialogDescription>
            The next run uses the new agent. The conversation so far is kept.
          </DialogDescription>
        </DialogHeader>
        {/* Mounted only while the dialog is open, so it always starts from the spec's values. */}
        <ChangeAgentForm spec={spec} isSaving={updateSpec.isPending} onSave={handleSave} />
      </DialogContent>
    </Dialog>
  )
}

interface ChangeAgentFormProps {
  spec: Spec
  isSaving: boolean
  onSave: (config: SpecAgentConfig) => void
}

function ChangeAgentForm({ spec, isSaving, onSave }: ChangeAgentFormProps) {
  const { data: agents, isLoading, isError } = useDetectedAgents()
  const specAgents = useMemo(() => agents?.filter((a) => isSpecAgentType(a.id)), [agents])
  const lastAgentChoices = useTaskUIStore((state) => state.lastAgentChoices)
  const selection = useAgentSelection({
    agents: specAgents,
    initial: {
      agentType: spec.agent_type ?? DEFAULT_SPEC_AGENT,
      agentModel: spec.agent_model,
      agentEffort: spec.agent_effort,
    },
    remembered: lastAgentChoices,
  })
  const { selectedAgent, agentModel, agentEffort, unavailableAgents } = selection
  // Undefined while the agents load or when none of the allowed ones can run
  const selectedType = isSpecAgentType(selectedAgent?.id) ? selectedAgent.id : null
  // Installed but not logged in or without its API key: setting it up fixes it
  const someNeedSetup = unavailableAgents.some((a) => a.installed)
  // A run can start while the dialog is open
  const isGenerating = spec.status === 'generating'

  /** Why Save is disabled, if it is. */
  const getNotice = (): string | null => {
    if (isLoading) return 'Loading agents...'
    if (!selectedType) {
      if (isError) return "Couldn't load the installed agents."
      return someNeedSetup
        ? 'No agent that can work on specs is set up yet. Set one up as the Agent list shows.'
        : 'No agent that can work on specs is installed.'
    }
    if (isGenerating) return 'The agent is running. You can save when it stops.'
    return null
  }

  const handleSave = () => {
    if (!selectedType) return
    onSave({ agent_type: selectedType, agent_model: agentModel || null, agent_effort: agentEffort })
  }

  return (
    <>
      <AgentConfigFields selection={selection} idPrefix="spec-change-" disabled={isSaving} />
      <p role="status" className="text-sm text-muted-foreground empty:sr-only">
        {getNotice()}
      </p>
      <DialogFooter>
        <DialogClose asChild>
          <Button type="button" variant="ghost" disabled={isSaving}>
            Cancel
          </Button>
        </DialogClose>
        <Button type="button" disabled={!selectedType || isGenerating || isSaving} onClick={handleSave}>
          {isSaving && <Loader2 className="animate-spin" aria-hidden="true" />}
          {isSaving ? 'Saving...' : 'Save'}
        </Button>
      </DialogFooter>
    </>
  )
}
