'use client'

import { useMutation, useQueryClient } from '@tanstack/react-query'
import { tasksApi } from '@/lib/api-client'
import type { ActionResponse } from '@/types/api'
import { toast } from 'sonner'
import { toastActionError } from '../utils/action-toasts'
import { invalidateTask } from './invalidate-task'
import { taskActionKey } from './use-running-actions'

/** Runs the checks of a spec PR again, on its last commit. Refused (409) when the checkout is not ready for them. */
export function useRunChecks(taskId: string) {
  const queryClient = useQueryClient()

  return useMutation({
    mutationKey: taskActionKey(taskId, 'run_checks'),
    mutationFn: (): Promise<ActionResponse> => tasksApi.verify(taskId),
    onSuccess: () => {
      toast.success('Checks started')
    },
    onError: (error: Error) => {
      toastActionError(error, `Failed to start the checks: ${error.message}`)
    },
    onSettled: () => invalidateTask(queryClient, taskId),
  })
}
