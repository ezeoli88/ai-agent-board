'use client'

import { useMutation, useQueryClient } from '@tanstack/react-query'
import { apiClient } from '@/lib/api-client'
import type { ActionResponse } from '@/types/api'
import { toast } from 'sonner'
import { toastActionError, toastMergeConflicts, toastPrCreated, toastWarnings } from '../utils/action-toasts'
import { invalidateTask } from './invalidate-task'
import { taskActionKey } from './use-running-actions'

/**
 * Commits the merge the user resolved and goes on to create the PR.
 *
 * A standard task answers `resolving` and its PR is created afterwards. A spec PR answers when
 * it is done: `approved` with the PR, or `merge_conflicts` when the base branch moved meanwhile.
 */
export function useResolveConflicts(taskId: string) {
  const queryClient = useQueryClient()

  return useMutation({
    mutationKey: taskActionKey(taskId, 'mark_resolved'),
    mutationFn: (): Promise<ActionResponse> =>
      apiClient.post<ActionResponse>(`/tasks/${taskId}/resolve-conflicts`),
    onSuccess: (data) => {
      switch (data.status) {
        case 'merge_conflicts':
          toastMergeConflicts(data.message)
          break
        case 'approved':
          toastPrCreated(data.pr_url)
          break
        default:
          toast.success('Conflicts resolved, creating the PR...')
      }
      toastWarnings(data.warnings)
    },
    onError: (error: Error) => {
      toastActionError(error, `Failed to resolve the conflicts: ${error.message}`)
    },
    // After a failure too: the merge may be committed and the card back in review
    onSettled: () => invalidateTask(queryClient, taskId),
  })
}
