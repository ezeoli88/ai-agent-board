'use client'

import { useMutation, useQueryClient } from '@tanstack/react-query'
import { apiClient } from '@/lib/api-client'
import type { ActionResponse } from '@/types/api'
import { toast } from 'sonner'
import { toastActionError } from '../utils/action-toasts'
import { invalidateTask } from './invalidate-task'
import { taskActionKey } from './use-running-actions'

/** Closes a spec from its PR card without creating a PR. Refused (409) once the card leaves `awaiting_review`. */
export function useMarkDone(taskId: string) {
  const queryClient = useQueryClient()

  return useMutation({
    mutationKey: taskActionKey(taskId, 'mark_done'),
    mutationFn: (): Promise<ActionResponse> => apiClient.post<ActionResponse>(`/tasks/${taskId}/mark-done`),
    onSuccess: () => {
      toast.success('Marked as done')
    },
    onError: (error: Error) => {
      toastActionError(error, `Failed to mark as done: ${error.message}`)
    },
    onSettled: () => invalidateTask(queryClient, taskId),
  })
}
