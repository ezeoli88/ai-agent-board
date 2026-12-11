'use client'

import { Loader2, RefreshCw, Rocket } from 'lucide-react'
import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { cn } from '@/lib/utils'
import { useApproveSpec, useRefineSpec } from '../hooks/use-spec-actions'
import type { Spec } from '../types'

interface SpecActionsProps {
  spec: Spec
  className?: string
  /** Called once a refine run has started, so the caller can show the chat. */
  onRefineStarted?: () => void
  /** Called from the "View Task" button of the toast shown after Send to Code. */
  onViewTask?: () => void
}

/**
 * The drawer's spec actions: start another refine run, or approve the spec
 * and create its coding task. Renders nothing once the spec can no longer
 * change (failed, cancelled, or already sent to code).
 */
export function SpecActions({ spec, className, onRefineStarted, onViewTask }: SpecActionsProps) {
  const approveSpec = useApproveSpec()
  const refineSpec = useRefineSpec()

  const isTerminal =
    spec.status === 'failed' || spec.status === 'cancelled' || (spec.status === 'ready' && !!spec.task_id)
  if (isTerminal) return null

  const isGenerating = spec.status === 'generating'
  const isBusy = isGenerating || refineSpec.isPending || approveSpec.isPending
  const hasContent = !!(spec.final_spec || spec.draft_spec)?.trim()

  const handleContinueRefining = () => {
    refineSpec.mutate(spec.id, {
      onSuccess: () => {
        toast.success('Refining started')
        onRefineStarted?.()
      },
      onError: (error) => {
        toast.error('Failed to start refining', {
          description: error instanceof Error ? error.message : 'An unexpected error occurred',
        })
      },
    })
  }

  const handleSendToCode = () => {
    approveSpec.mutate(spec.id, {
      onSuccess: (data) => {
        const taskId = (data as { task?: { id?: string } })?.task?.id
        toast.success('Spec approved! Task created.', {
          description: taskId ? 'Navigate to the task to start coding.' : undefined,
          action: taskId && onViewTask ? { label: 'View Task', onClick: onViewTask } : undefined,
        })
      },
      onError: (error) => {
        toast.error('Failed to approve spec', {
          description: error instanceof Error ? error.message : 'An unexpected error occurred',
        })
      },
    })
  }

  return (
    <div className={cn('space-y-2', className)}>
      <div className="flex gap-2">
        <Button
          variant="outline"
          size="sm"
          className="flex-1"
          onClick={handleContinueRefining}
          disabled={isBusy}
        >
          {refineSpec.isPending ? <Loader2 className="animate-spin" /> : <RefreshCw />}
          {refineSpec.isPending ? 'Starting...' : 'Continue Refining'}
        </Button>
        <Button
          size="sm"
          className="flex-1"
          onClick={handleSendToCode}
          disabled={!hasContent || isBusy}
        >
          {approveSpec.isPending ? <Loader2 className="animate-spin" /> : <Rocket />}
          {approveSpec.isPending ? 'Creating task...' : 'Send to Code'}
        </Button>
      </div>
      {!hasContent && !isGenerating && (
        <p className="text-xs text-muted-foreground">
          Send to Code needs a spec first. Continue Refining lets the agent write one.
        </p>
      )}
    </div>
  )
}
