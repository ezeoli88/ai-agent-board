'use client'

import { Loader2, Trash2 } from 'lucide-react'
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
import { useTask } from '@/features/tasks/hooks/use-task'
import { useSpec } from '../hooks/use-spec'
import { useDeleteSpec } from '../hooks/use-spec-mutations'
import type { Spec } from '../types'

export interface DeleteSpecButtonProps {
  /** ID of the spec to delete. */
  specId: string
  /** Called after the server confirms the deletion (e.g. to close the drawer). */
  onDeleted?: () => void
  /** Render a small trash icon (labelled "Delete spec") instead of a labelled button. */
  iconOnly?: boolean
  className?: string
}

/** What goes with the spec and what stays. Only a spec that was sent to coding has a branch, and cards. */
function deleteDescription(spec: Spec | undefined, hasPullRequest: boolean): string {
  const deleted = 'This permanently deletes the spec, its chat and its attachments'
  const sentences = spec?.branch_name
    ? [
        spec.pr_task_id
          ? `${deleted}, the cards of its tasks and its Spec PR card.`
          : `${deleted}, and the cards of its tasks.`,
        `The branch ${spec.branch_name} and its commits stay in your repository, and any uncommitted changes stay in your checkout.`,
        hasPullRequest && 'Its pull request is not closed: it stays as it is on GitHub or GitLab.',
      ]
    : [`${deleted}.`, spec?.task_id && 'The task created from it stays.', 'Your checkout is not touched.']
  return [...sentences, "This can't be undone."].filter(Boolean).join(' ')
}

/**
 * DeleteSpecButton - permanently deletes a spec (`DELETE /api/specs/:id`).
 *
 * Specs are disposable: once coding starts, the code is the source of truth. The
 * task cards and the Spec PR card of a sent spec are deleted with it. Its branch,
 * its commits, its pull request and the checkout are left alone, and the dialog
 * says so. A single task created from the spec, as before spec chains, stays and
 * only loses its link. Render it only for specs that are not generating (the
 * parent shows Stop agent instead).
 */
export function DeleteSpecButton({ specId, onDeleted, iconOnly, className }: DeleteSpecButtonProps) {
  const deleteSpec = useDeleteSpec()
  // Not once it is deleted: reading it again would only return 404
  const { data: spec } = useSpec(deleteSpec.isSuccess ? null : specId)
  const isPending = deleteSpec.isPending
  // Nor the card while it is being deleted: the server's event about it comes before its answer
  const { data: prCard } = useTask((!isPending && spec?.pr_task_id) || '')

  // mutateAsync instead of mutate(..., { onSuccess }): the deletion unmounts this
  // component, and TanStack Query skips per-call callbacks of an unmounted
  // observer. The promise still settles, so the toast always shows.
  const handleConfirm = async () => {
    try {
      await deleteSpec.mutateAsync(specId)
      toast.success('Spec deleted')
      onDeleted?.()
    } catch (error) {
      console.error('Failed to delete spec:', error)
      toast.error('Failed to delete spec', {
        description: error instanceof Error ? error.message : 'An unexpected error occurred',
      })
    }
  }

  return (
    <AlertDialog>
      <AlertDialogTrigger asChild>
        <Button
          variant="ghost"
          size={iconOnly ? 'icon-xs' : 'sm'}
          className={className}
          disabled={isPending}
          aria-label={iconOnly ? 'Delete spec' : undefined}
        >
          {isPending ? (
            <Loader2 className={iconOnly ? 'size-3.5 animate-spin' : 'size-4 animate-spin'} aria-hidden="true" />
          ) : (
            <Trash2 className={iconOnly ? 'size-3.5' : 'size-4'} aria-hidden="true" />
          )}
          {!iconOnly && (isPending ? 'Deleting...' : 'Delete')}
        </Button>
      </AlertDialogTrigger>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>Delete this spec?</AlertDialogTitle>
          <AlertDialogDescription>{deleteDescription(spec, !!prCard?.pr_url)}</AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>Keep spec</AlertDialogCancel>
          {/* Use the variant prop, not a bg-destructive className: the default variant's
              unlayered .bg-gradient-primary rule beats Tailwind utilities and stays purple. */}
          <AlertDialogAction onClick={handleConfirm} disabled={isPending} variant="destructive">
            Delete spec
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}
