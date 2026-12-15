'use client'

import { useState } from 'react'
import { Link, useNavigate } from '@tanstack/react-router'
import { AlertCircle, FileQuestion } from 'lucide-react'
import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { Skeleton } from '@/components/ui/skeleton'
import { InlineEdit } from '@/features/tasks/components/inline-edit'
import { ApiClientError } from '@/lib/api-client'
import { useSpec } from '../../hooks/use-spec'
import { useUpdateSpec } from '../../hooks/use-spec-mutations'
import { opensOnDocument } from '../../lib/stage'
import type { Spec } from '../../types'
import { CancelSpecButton } from '../cancel-spec-button'
import { DeleteSpecButton } from '../delete-spec-button'
import { SpecAgentButton } from '../spec-agent-button'
import { SpecStatusBadge } from '../spec-status-badge'
import { GenerateStage } from './generate-stage'
import { RefineStage } from './refine-stage'
import { SentStage } from './sent-stage'
import { SpecStepper } from './spec-stepper'
import type { StageTab, StageTabProps } from './stage-panes'
import { ValidateStage } from './validate-stage'

interface SpecPanelProps {
  specId: string
}

const isNotFound = (error: unknown) => error instanceof ApiClientError && error.statusCode === 404

/** The open spec: header (title, status, Stop agent or Delete, agent), stepper and its stage's panel. */
export function SpecPanel({ specId }: SpecPanelProps) {
  const { data: spec, isLoading, error, refetch, isFetching } = useSpec(specId)

  // 404 first: a refetch that fails keeps the old data, and a deleted spec must not linger.
  if (isNotFound(error)) return <NotFoundState />
  if (spec) return <LoadedPanel spec={spec} isFetching={isFetching} />
  if (isLoading) return <PanelSkeleton />
  if (error) {
    return (
      <div role="alert" className="flex h-full flex-col items-center justify-center gap-3 p-6 text-center">
        <AlertCircle className="h-8 w-8 text-destructive" aria-hidden="true" />
        <h2 className="text-base font-semibold">Couldn&apos;t load this spec</h2>
        <p className="max-w-md text-sm text-muted-foreground">{error.message}</p>
        <Button type="button" size="sm" variant="outline" disabled={isFetching} onClick={() => refetch()}>
          Try again
        </Button>
      </div>
    )
  }
  return <NotFoundState />
}

/**
 * The tab a spec shows where only one pane fits. It depends on the spec when
 * the spec opens; after that only the user changes it. A spec from the cache can
 * be out of date (the user left while the agent was working), so "when it opens"
 * lasts until the first fetch ends.
 */
function useStageTab(spec: Spec, isFetching: boolean): StageTabProps {
  const [chosenTab, setChosenTab] = useState<StageTab | null>(null)
  const tab = chosenTab ?? (opensOnDocument(spec) ? 'document' : 'chat')
  if (chosenTab === null && !isFetching) setChosenTab(tab)
  return { tab, onTabChange: setChosenTab }
}

function LoadedPanel({ spec, isFetching }: { spec: Spec; isFetching: boolean }) {
  const navigate = useNavigate()
  const updateSpec = useUpdateSpec()
  const stageTab = useStageTab(spec, isFetching)
  // While an agent runs the title is locked and Stop agent replaces Delete
  const isGenerating = spec.status === 'generating'

  const handleSaveTitle = async (title: string) => {
    try {
      await updateSpec.mutateAsync({ id: spec.id, input: { title } })
      toast.success('Title updated')
    } catch (error) {
      console.error('Failed to update title:', error)
      toast.error('Failed to update title', {
        description: error instanceof Error ? error.message : 'An unexpected error occurred',
      })
      throw error // re-throw so InlineEdit stays in edit mode
    }
  }

  return (
    <div className="flex h-full min-h-0 flex-col">
      <header className="shrink-0 space-y-3 border-b border-border px-4 py-4 md:px-6">
        {/* The title keeps at least `basis-60`: in a narrow panel the rest goes to the next line. */}
        <div className="flex flex-wrap items-start gap-x-3 gap-y-2">
          <div className="min-w-0 grow basis-60 text-lg font-semibold tracking-tight wrap-anywhere">
            <InlineEdit
              value={spec.title}
              onSave={handleSaveTitle}
              isSaving={updateSpec.isPending}
              disabled={isGenerating}
              minLength={1}
              placeholder="Enter spec title..."
              inputClassName="text-lg font-semibold tracking-tight h-auto py-1"
            />
          </div>
          <div className="flex shrink-0 items-center gap-2 pt-1">
            <SpecStatusBadge status={spec.status} />
            {/* Gated on the server status: a stuck run whose stream never
                connects must still be stoppable. */}
            {isGenerating ? (
              <CancelSpecButton specId={spec.id} />
            ) : (
              <DeleteSpecButton
                specId={spec.id}
                onDeleted={() => navigate({ to: '/specs' })}
                className="text-muted-foreground hover:text-destructive"
              />
            )}
          </div>
        </div>
        <SpecAgentButton spec={spec} />
        <SpecStepper spec={spec} />
      </header>
      {/* Scrolls for a sent spec. The stages with a chat scroll their own panes, and fit here
          except in a short window. `relative`: see `PaneScroll`. */}
      <div className="relative flex min-h-0 flex-1 flex-col overflow-y-auto">
        <StageContent spec={spec} {...stageTab} />
      </div>
    </div>
  )
}

function StageContent({ spec, ...stageTab }: StageTabProps & { spec: Spec }) {
  switch (spec.stage) {
    case 'refine':
      return <RefineStage spec={spec} {...stageTab} />
    case 'generate':
      return <GenerateStage spec={spec} {...stageTab} />
    case 'validate':
      return <ValidateStage spec={spec} {...stageTab} />
    case 'sent':
    case 'closed':
      return (
        <div className="p-4 md:p-6">
          <SentStage spec={spec} />
        </div>
      )
  }
}

function NotFoundState() {
  return (
    <div className="flex h-full flex-col items-center justify-center gap-3 p-6 text-center">
      <FileQuestion className="h-8 w-8 text-muted-foreground" aria-hidden="true" />
      <h2 className="text-base font-semibold">Spec not found</h2>
      <p className="max-w-md text-sm text-muted-foreground">It may have been deleted.</p>
      <Button size="sm" variant="outline" asChild>
        <Link to="/specs">Back to specs</Link>
      </Button>
    </div>
  )
}

function PanelSkeleton() {
  return (
    <div className="space-y-4 px-4 py-4 md:px-6" aria-busy="true" aria-label="Loading spec">
      <div className="flex items-center gap-3">
        <Skeleton className="h-7 w-2/3" />
        <Skeleton className="ml-auto h-5 w-16" />
      </div>
      <div className="flex gap-2">
        {Array.from({ length: 4 }).map((_, i) => (
          <Skeleton key={i} className="h-7 w-24" />
        ))}
      </div>
      <Skeleton className="h-64 w-full" />
    </div>
  )
}
