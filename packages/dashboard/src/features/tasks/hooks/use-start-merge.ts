'use client'

import { useMutation, useQueryClient } from '@tanstack/react-query'
import { apiClient } from '@/lib/api-client'
import { toast } from 'sonner'
import { toastActionError, toastEditorNotOpened, toastWarnings } from '../utils/action-toasts'
import { invalidateTask } from './invalidate-task'
import { taskActionKey } from './use-running-actions'

interface StartMergeResponse {
  /** False when the merge started but VS Code could not be opened: `warnings` says why. */
  opened: boolean
  path: string
  conflict_files: string[]
  warnings?: string[]
}

/**
 * Starts merging the base branch in the checkout of a spec PR and opens it in VS Code.
 * With the merge already in progress, the server only opens VS Code.
 */
export function useStartMerge(taskId: string) {
  const queryClient = useQueryClient()

  return useMutation({
    mutationKey: taskActionKey(taskId, 'start_merge'),
    mutationFn: (): Promise<StartMergeResponse> =>
      apiClient.post<StartMergeResponse>(`/tasks/${taskId}/start-merge`),
    onSuccess: ({ opened, path, warnings }) => {
      if (opened) {
        toast.success('VS Code opened', { description: `Merge in progress in ${path}` })
      } else if (!warnings?.length) {
        toastEditorNotOpened(path)
      }
      toastWarnings(warnings)
    },
    onError: (error: Error) => {
      toastActionError(error, `Failed to start the merge: ${error.message}`)
    },
    onSettled: () => invalidateTask(queryClient, taskId),
  })
}
