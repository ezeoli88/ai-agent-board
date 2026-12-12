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

export interface CancelSpecButtonProps {
  /** ID of the spec whose running agent should be stopped. */
  specId: string
  className?: string
}

/**
 * CancelSpecButton - stops the running spec agent (`POST /api/specs/:id/cancel`)
 * and marks the spec as `cancelled`.
 *
 * `cancelled` is terminal: the backend rejects refine and feedback from it and
 * the UI locks editing, so the action is confirmed through an AlertDialog.
 *
 * Render it only while `spec.status === 'generating'`. Once the status changes,
 * the parent unmounts the button and its dialog, so a spec that finished while
 * the dialog was open cannot be cancelled by a stale confirmation.
 */
export function CancelSpecButton({ specId, className }: CancelSpecButtonProps) {
  const cancelSpec = useCancelSpec()
  const isPending = cancelSpec.isPending

  // mutateAsync instead of mutate(..., { onSuccess }): a successful cancel flips
  // the status (via SSE and query invalidation), which unmounts this component,
  // and TanStack Query skips per-call callbacks of an unmounted observer. The
  // promise still settles, so the toast always shows.
  const handleConfirm = async () => {
    try {
      await cancelSpec.mutateAsync(specId)
      toast.success('Agent stopped', {
        description: 'The spec was marked as cancelled.',
      })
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
          <AlertDialogDescription>
            The running agent will be stopped and this spec will be marked as cancelled. A
            cancelled spec can&apos;t be refined, edited, or sent to code. Any draft generated so
            far stays readable.
          </AlertDialogDescription>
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
