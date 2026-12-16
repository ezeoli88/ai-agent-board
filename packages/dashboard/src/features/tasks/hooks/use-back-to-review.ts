'use client'

import { useMutation, useQueryClient } from '@tanstack/react-query'
import { apiClient } from '@/lib/api-client'
import type { ActionResponse } from '@/types/api'
import { toast } from 'sonner'
import { toastActionError } from '../utils/action-toasts'
import { invalidateTask } from './invalidate-task'
import { taskActionKey } from './use-running-actions'

/** Takes a spec PR out of `merge_conflicts`. Refused (409) while a merge is in progress. */
export function useBackToReview(taskId: string) {
  const queryClient = useQueryClient()

  return useMutation({
    mutationKey: taskActionKey(taskId, 'back_to_review'),
    mutationFn: (): Promise<ActionResponse> =>
      apiClient.post<ActionResponse>(`/tasks/${taskId}/back-to-review`),
    onSuccess: () => {
      toast.success('Back in review. You can ask for changes in the chat.')
    },
    onError: (error: Error) => {
      toastActionError(error, `Failed to go back to review: ${error.message}`)
    },
    onSettled: () => invalidateTask(queryClient, taskId),
  })
}
