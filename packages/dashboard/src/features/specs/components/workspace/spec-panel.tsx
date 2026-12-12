'use client'

import { Link, useNavigate } from '@tanstack/react-router'
import { AlertCircle, FileQuestion } from 'lucide-react'
import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { Skeleton } from '@/components/ui/skeleton'
import { InlineEdit } from '@/features/tasks/components/inline-edit'
import { ApiClientError } from '@/lib/api-client'
import { useSpec } from '../../hooks/use-spec'
import { useUpdateSpec } from '../../hooks/use-spec-mutations'
import type { Spec } from '../../types'
import { CancelSpecButton } from '../cancel-spec-button'
import { DeleteSpecButton } from '../delete-spec-button'
import { SpecStatusBadge } from '../spec-status-badge'
import { GenerateStage } from './generate-stage'
import { RefineStage } from './refine-stage'
import { SentStage } from './sent-stage'
import { SpecStepper } from './spec-stepper'
import { ValidateStage } from './validate-stage'

interface SpecPanelProps {
  specId: string
}

const isNotFound = (error: unknown) => error instanceof ApiClientError && error.statusCode === 404

/** The open spec: header (title, status, Stop agent or Delete), stepper and its stage's panel. */
export function SpecPanel({ specId }: SpecPanelProps) {
  const { data: spec, isLoading, error, refetch, isFetching } = useSpec(specId)

  // 404 first: a refetch that fails keeps the old data, and a deleted spec must not linger.
  if (isNotFound(error)) return <NotFoundState />
  if (spec) return <LoadedPanel spec={spec} />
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

function LoadedPanel({ spec }: { spec: Spec }) {
  const navigate = useNavigate()
  const updateSpec = useUpdateSpec()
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
        <div className="flex items-start gap-3">
          <div className="min-w-0 flex-1 text-lg font-semibold tracking-tight">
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
        <SpecStepper spec={spec} />
      </header>
      <div className="min-h-0 flex-1 overflow-y-auto p-4 md:p-6">
        <StageContent spec={spec} />
      </div>
    </div>
  )
}

function StageContent({ spec }: { spec: Spec }) {
  switch (spec.stage) {
    case 'refine':
      return <RefineStage spec={spec} />
    case 'generate':
      return <GenerateStage spec={spec} />
    case 'validate':
      return <ValidateStage spec={spec} />
    case 'sent':
    case 'closed':
      return <SentStage spec={spec} />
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
