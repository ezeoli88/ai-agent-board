'use client'

import { useMemo, useRef, useState } from 'react'
import { useNavigate } from '@tanstack/react-router'
import { FileText, Loader2, Paperclip, Sparkles, X } from 'lucide-react'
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
import { toast } from 'sonner'
import { ALLOWED_ATTACHMENT_EXTENSIONS, MAX_ATTACHMENT_BYTES, type Spec } from '../types'
import { useSpecUIStore } from '../stores/spec-ui-store'
import { useCreateSpec, useIsCreatingSpec } from '../hooks/use-spec-mutations'
import { useRefineSpec } from '../hooks/use-spec-actions'
import { useUploadSpecAttachments } from '../hooks/use-spec-attachments'
import { ATTACHMENT_ACCEPT, checkAttachmentFiles, formatFileSize } from '../lib/attachment-files'
import { isSpecAgentType } from '../lib/spec-agents'
import { useRepoStore } from '@/features/repos/stores/repo-store'
import { useDetectedAgents } from '@/features/setup/hooks/use-detected-agents'
import { useSettings } from '@/features/setup/hooks/use-settings'
import { useTaskUIStore } from '@/features/tasks/stores/task-ui-store'
import { useAgentSelection } from '@/features/tasks/hooks/use-agent-selection'
import { AgentConfigFields } from '@/features/tasks/components/agent-config-fields'
import { useDraftStore, useDraftText, type DraftFile, type DraftKey } from '@/stores/draft-store'

const ATTACHMENT_HINT = `${ALLOWED_ATTACHMENT_EXTENSIONS.join(' ')}, up to ${
  MAX_ATTACHMENT_BYTES / (1024 * 1024)
} MB each`

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : 'An unexpected error occurred'
}

/** "<error message>. <hint>" without doubling a trailing period. */
function withHint(error: unknown, hint: string): string {
  return `${errorMessage(error).replace(/\.\s*$/, '')}. ${hint}`
}

const NO_FILES: DraftFile[] = []

/**
 * New Spec dialog. Submitting creates the spec, uploads the picked files,
 * starts the refine agent and opens the spec in the workspace.
 *
 * The idea and its files are a draft of the selected repo. Closing the dialog
 * keeps it: only Cancel, and the creation of the spec (`useCreateSpec`), discard it.
 */
export function CreateSpecDialog() {
  const isCreateModalOpen = useSpecUIStore((state) => state.isCreateModalOpen)
  const closeCreateModal = useSpecUIStore((state) => state.closeCreateModal)
  const navigate = useNavigate()
  const createSpecMutation = useCreateSpec()
  const uploadMutation = useUploadSpecAttachments()
  const refineSpecMutation = useRefineSpec()
  const { selectedRepoId } = useRepoStore()
  const { data: agents } = useDetectedAgents()
  const { data: settings } = useSettings()

  const draftKey: DraftKey = `new-spec:${selectedRepoId ?? ''}`
  const draft = useDraftText(draftKey)
  const draftFiles = useDraftStore((state) => state.files[draftKey]) ?? NO_FILES
  const setFiles = useDraftStore((state) => state.setFiles)
  const discardDraft = useDraftStore((state) => state.discard)

  // What is being submitted. It covers the whole create → upload → refine chain,
  // including the gaps between mutations, so the form cannot be submitted twice.
  // The form shows it meanwhile: the draft is gone once the spec exists.
  const [submission, setSubmission] = useState<{ userInput: string; files: DraftFile[] } | null>(null)
  const { userInput, files } = submission ?? { userInput: draft.text, files: draftFiles }
  // The user can leave while the spec is being created and find this dialog, with its draft, on return
  const isCreating = useIsCreatingSpec()
  const isSubmitting = submission !== null || isCreating
  const missingFiles = files.filter(({ file }) => !file)
  const fileInputRef = useRef<HTMLInputElement>(null)

  // Last agent choice is shared with the New Task dialog (task UI store), so
  // both creation flows start from the same agent / model / effort.
  const lastAgentType = useTaskUIStore((state) => state.lastAgentType)
  const lastAgentModel = useTaskUIStore((state) => state.lastAgentModel)
  const lastAgentEffort = useTaskUIStore((state) => state.lastAgentEffort)
  const setLastAgent = useTaskUIStore((state) => state.setLastAgent)
  const lastAgentChoices = useTaskUIStore((state) => state.lastAgentChoices)

  // Specs run read-only, so only the agents the CLI can restrict are offered.
  // A remembered or default MiniMax/OpenRouter is dropped (with its model and
  // effort) so the selection heals to an allowed agent, even before the agents
  // load or when none of the allowed ones is installed.
  const specAgents = useMemo(() => agents?.filter((a) => isSpecAgentType(a.id)), [agents])
  const settingsDefaultAgent = settings?.default_agent_type
  const agentSelection = useAgentSelection({
    agents: specAgents,
    defaultAgentType: isSpecAgentType(settingsDefaultAgent) ? settingsDefaultAgent : null,
    initial: isSpecAgentType(lastAgentType)
      ? { agentType: lastAgentType, agentModel: lastAgentModel, agentEffort: lastAgentEffort }
      : undefined,
    remembered: lastAgentChoices,
  })
  const { agentType, agentModel, agentEffort } = agentSelection
  // null while agents are unknown or none of the allowed ones is installed:
  // the request then omits the agent and the server defaults to Claude Code.
  const specAgentType = isSpecAgentType(agentType) ? agentType : null

  const handleCancel = () => {
    discardDraft(draftKey)
    closeCreateModal()
  }

  const handleFilesPicked = (e: React.ChangeEvent<HTMLInputElement>) => {
    const picked = Array.from(e.target.files ?? [])
    e.target.value = '' // lets the user pick the same file again
    const { accepted, rejected } = checkAttachmentFiles(picked)
    for (const { message } of rejected) toast.error(message)
    if (accepted.length === 0) return
    // Picking a file with the same name again replaces the earlier one
    setFiles(draftKey, [
      ...files.filter((f) => !accepted.some((a) => a.name === f.name)),
      ...accepted.map((file) => ({ name: file.name, file })),
    ])
  }

  const removeFile = (name: string) => setFiles(draftKey, files.filter((f) => f.name !== name))

  /** Uploads the picked files; false (after telling the user which ones) if it failed. */
  const uploadFiles = async (specId: string): Promise<boolean> => {
    if (files.length === 0) return true
    try {
      await uploadMutation.mutateAsync({ id: specId, files: files.flatMap(({ file }) => file ?? []) })
      return true
    } catch (error) {
      console.error('Failed to upload spec attachments:', error)
      toast.error(
        `Spec created, but these files failed to upload: ${files.map((f) => f.name).join(', ')}`,
        { description: withHint(error, 'Add them again in the chat, then click Clarify idea.') },
      )
      return false
    }
  }

  const startRefining = async (specId: string) => {
    try {
      await refineSpecMutation.mutateAsync(specId)
    } catch (error) {
      console.error('Failed to start spec refinement:', error)
      toast.error('Spec created, but the agent did not start', {
        description: withHint(error, 'You can start it from the spec.'),
      })
    }
  }

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault()

    if (!selectedRepoId) {
      toast.error('No repository selected. Please select a repository first.')
      return
    }

    const idea = userInput.trim()
    if (!idea) {
      toast.error('Please describe your idea.')
      return
    }

    if (missingFiles.length > 0) return // The reason is next to the files

    setSubmission({ userInput, files })
    try {
      await createUploadAndRefine(selectedRepoId, idea)
    } finally {
      setSubmission(null)
    }
  }

  const createUploadAndRefine = async (repositoryId: string, idea: string) => {
    let spec: Spec
    try {
      spec = await createSpecMutation.mutateAsync({
        repository_id: repositoryId,
        user_input: idea,
        title: idea.slice(0, 100),
        ...(specAgentType
          ? {
              agent_type: specAgentType,
              ...(agentModel ? { agent_model: agentModel } : {}),
              // Sent explicitly (null = "Default") whenever an agent is chosen
              agent_effort: agentEffort,
            }
          : {}),
      })
    } catch (error) {
      console.error('Failed to create spec:', error)
      toast.error('Failed to create spec', { description: errorMessage(error) })
      return
    }

    if (specAgentType) {
      setLastAgent(specAgentType, agentModel || null, agentEffort)
    }

    // The agent reads the attachments on its first turn, so refining starts
    // only once they are stored. After a failed upload the spec opens not
    // started: the user adds the files again and clicks Clarify idea there.
    if (await uploadFiles(spec.id)) {
      await startRefining(spec.id)
    }

    closeCreateModal()
    navigate({ to: '/specs/$specId', params: { specId: spec.id } })
  }

  const handleOpenChange = (open: boolean) => {
    if (!open && !isSubmitting) closeCreateModal()
  }

  const pendingLabel = uploadMutation.isPending
    ? 'Uploading files...'
    : refineSpecMutation.isPending
      ? 'Starting...'
      : 'Creating...'

  return (
    <Dialog open={isCreateModalOpen} onOpenChange={handleOpenChange}>
      <DialogContent className="sm:max-w-[500px] overflow-hidden">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <FileText className="h-5 w-5 text-primary" />
            New Spec
          </DialogTitle>
          <DialogDescription>
            Describe your idea. The agent reads it and any attached files, explores the codebase
            and asks you one question at a time until the brief is clear.
          </DialogDescription>
        </DialogHeader>

        <form onSubmit={handleSubmit} className="space-y-6 pt-2">
          {/* User Input */}
          <div className="space-y-2">
            <Label htmlFor="spec-user-input">What do you want to build?</Label>
            <Textarea
              id="spec-user-input"
              value={userInput}
              onChange={(e) => draft.change(e.target.value)}
              placeholder="e.g., Add a notification system with email and in-app channels"
              className="min-h-[120px] resize-none"
              disabled={isSubmitting}
            />
            <p className="text-xs text-muted-foreground">
              A high-level description is enough. You will answer the agent&apos;s questions next.
            </p>
          </div>

          {/* Attachments */}
          <div className="space-y-2">
            <div className="flex items-center justify-between gap-2">
              <span className="text-sm font-medium leading-none">Attachments</span>
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={isSubmitting}
                aria-describedby="spec-attachments-hint"
                onClick={() => fileInputRef.current?.click()}
              >
                <Paperclip className="h-4 w-4" aria-hidden="true" />
                Add files
              </Button>
            </div>
            <input
              ref={fileInputRef}
              type="file"
              multiple
              className="sr-only"
              aria-label="Attachments"
              tabIndex={-1}
              accept={ATTACHMENT_ACCEPT}
              disabled={isSubmitting}
              onChange={handleFilesPicked}
            />
            {files.length > 0 && (
              <ul aria-label="Files to attach" className="max-h-32 space-y-1 overflow-y-auto rounded-md border p-2">
                {files.map(({ name, file }) => (
                  <li key={name} className="flex items-center gap-2 text-sm">
                    <Paperclip className="h-3.5 w-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
                    <span className="min-w-0 flex-1 truncate" title={name}>
                      {name}
                    </span>
                    {file ? (
                      <span className="text-xs text-muted-foreground">{formatFileSize(file.size)}</span>
                    ) : (
                      <span className="text-xs text-destructive">Not attached</span>
                    )}
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon"
                      className="h-6 w-6"
                      aria-label={`Remove ${name}`}
                      disabled={isSubmitting}
                      onClick={() => removeFile(name)}
                    >
                      <X className="h-3.5 w-3.5" aria-hidden="true" />
                    </Button>
                  </li>
                ))}
              </ul>
            )}
            {missingFiles.length > 0 && (
              <p id="spec-missing-files" className="text-xs wrap-anywhere text-destructive">
                The page was reloaded, so these files are no longer attached:{' '}
                {missingFiles.map(({ name }) => name).join(', ')}. Add them again or remove them.
              </p>
            )}
            <p id="spec-attachments-hint" className="text-xs text-muted-foreground">
              Optional mockups, notes or docs for the agent: {ATTACHMENT_HINT}.
            </p>
          </div>

          {/* Agent, Model & Effort */}
          <AgentConfigFields selection={agentSelection} idPrefix="spec-" disabled={isSubmitting} />

          {/* Actions */}
          <div className="flex justify-end gap-3">
            <Button
              type="button"
              variant="ghost"
              onClick={handleCancel}
              disabled={isSubmitting}
            >
              Cancel
            </Button>
            <Button
              type="submit"
              disabled={!selectedRepoId || !userInput.trim() || missingFiles.length > 0 || isSubmitting}
              aria-describedby={missingFiles.length > 0 ? 'spec-missing-files' : undefined}
            >
              {isSubmitting ? (
                <>
                  <Loader2 className="h-4 w-4 mr-2 animate-spin" />
                  {pendingLabel}
                </>
              ) : (
                <>
                  <Sparkles className="h-4 w-4 mr-2" />
                  Clarify idea
                </>
              )}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  )
}
