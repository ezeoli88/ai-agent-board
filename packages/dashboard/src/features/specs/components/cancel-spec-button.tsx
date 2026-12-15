'use client'

import { Loader2, XCircle } from 'lucide-react'
import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  AlertDialogTrigger,
} from '@/components/ui/alert-dialog'
import { useCancelSpec } from '../hooks/use-spec-actions'
import { useSpec } from '../hooks/use-spec'
import type { Spec } from '../types'

export interface CancelSpecButtonProps {
  /** ID of the spec whose running agent should be stopped. */
  specId: string
  className?: string
}

/** What stopping does now. A sent spec has a PR card once its tasks are done, and then only the card runs. */
function stopDescription(spec: Spec | undefined): string {
  if (spec?.stage !== 'sent') {
    return 'This stops the current run. Your messages and the last saved version of the spec are kept, and you can retry from here.'
  }
  return spec.pr_task_id
    ? 'This stops what is running on the Spec PR card (its checks or your change request), and the card goes back to review. The commits already made stay on the spec branch. Any unfinished changes stay uncommitted in your checkout.'
    : 'This stops the running task, and no further task starts. The commits already made stay on the spec branch. The unfinished changes of this task stay uncommitted in your checkout, and you can Retry from here.'
}

/**
 * CancelSpecButton - stops the running spec agent (`POST /api/specs/:id/cancel`).
 *
 * While the spec is being planned it becomes `cancelled` at once: it keeps its
 * messages and its last saved version, and the stage offers Retry. The current
 * run's work is lost, though, so the action is confirmed through an AlertDialog.
 *
 * While it is implementing, the server only asks the run to stop, and the spec
 * stays `generating` until it ends. The dialog is about the whole spec, not one
 * task: it stays open when the chain moves on, and says what would stop now.
 *
 * Render it only while `spec.status === 'generating'`. Once the status changes,
 * the parent unmounts the button and its dialog, so a spec that finished while
 * the dialog was open cannot be cancelled by a stale confirmation.
 */
export function CancelSpecButton({ specId, className }: CancelSpecButtonProps) {
  const { data: spec } = useSpec(specId)
  const cancelSpec = useCancelSpec()
  // A requested stop is under way until the run ends, which unmounts this component
  const isPending = cancelSpec.isPending || cancelSpec.data?.status === 'cancel_requested'

  // mutateAsync instead of mutate(..., { onSuccess }): a successful cancel flips
  // the status (via SSE and query invalidation), which unmounts this component,
  // and TanStack Query skips per-call callbacks of an unmounted observer. The
  // promise still settles, so the toast always shows.
  const handleConfirm = async () => {
    try {
      const { status } = await cancelSpec.mutateAsync(specId)
      if (status === 'cancel_requested') {
        toast.info('Stopping the agent', { description: 'The spec updates when its run ends.' })
      } else {
        toast.success('Agent stopped', { description: 'The spec was marked as cancelled.' })
      }
    } catch (error) {
      console.error('Failed to cancel spec:', error)
      toast.error('Failed to stop the agent', {
        description: error instanceof Error ? error.message : 'An unexpected error occurred',
      })
    }
  }

  return (
    <AlertDialog>
      <AlertDialogTrigger asChild>
        <Button variant="destructive" size="sm" className={className} disabled={isPending}>
          {isPending ? (
            <Loader2 className="size-4 animate-spin" aria-hidden="true" />
          ) : (
            <XCircle className="size-4" aria-hidden="true" />
          )}
          {isPending ? 'Stopping...' : 'Stop agent'}
        </Button>
      </AlertDialogTrigger>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>Stop the agent?</AlertDialogTitle>
          <AlertDialogDescription>{stopDescription(spec)}</AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>Keep running</AlertDialogCancel>
          {/* Use the variant prop, not a bg-destructive className: the default variant's
              unlayered .bg-gradient-primary rule beats Tailwind utilities and stays purple. */}
          <AlertDialogAction onClick={handleConfirm} disabled={isPending} variant="destructive">
            Stop agent
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}
