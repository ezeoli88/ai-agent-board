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
import { useDeleteSpec } from '../hooks/use-spec-mutations'

export interface DeleteSpecButtonProps {
  /** ID of the spec to delete. */
  specId: string
  /** Called after the server confirms the deletion (e.g. to close the drawer). */
  onDeleted?: () => void
  className?: string
}

/**
 * DeleteSpecButton - permanently deletes a spec (`DELETE /api/specs/:id`).
 *
 * The endpoint only removes the database row; it runs no git commands. Render
 * it only for specs that are not generating (the parent shows Stop agent
 * instead) and that have no task: `tasks.spec_id` references the spec, so the
 * database rejects deleting a spec a task was created from.
 */
export function DeleteSpecButton({ specId, onDeleted, className }: DeleteSpecButtonProps) {
  const deleteSpec = useDeleteSpec()
  const isPending = deleteSpec.isPending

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
          size="sm"
          className={className}
          disabled={isPending}
        >
          {isPending ? (
            <Loader2 className="size-4 animate-spin" aria-hidden="true" />
          ) : (
            <Trash2 className="size-4" aria-hidden="true" />
          )}
          {isPending ? 'Deleting...' : 'Delete'}
        </Button>
      </AlertDialogTrigger>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>Delete this spec?</AlertDialogTitle>
          <AlertDialogDescription>
            The spec and its draft will be permanently deleted. This can&apos;t be undone.
          </AlertDialogDescription>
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
