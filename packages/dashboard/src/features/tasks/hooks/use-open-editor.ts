'use client'

import { useMutation } from '@tanstack/react-query'
import { apiClient } from '@/lib/api-client'
import { toast } from 'sonner'
import { READING_TIME_MS } from '../utils/action-toasts'
import { taskActionKey } from './use-running-actions'

interface OpenEditorResponse {
  opened: boolean
  path: string
}

/** Opens a task's code in VS Code: its worktree, or the repository's checkout for a spec card. */
export function useOpenEditor(taskId: string) {
  return useMutation({
    mutationKey: taskActionKey(taskId, 'open_editor'),
    mutationFn: (): Promise<OpenEditorResponse> =>
      apiClient.post<OpenEditorResponse>(`/tasks/${taskId}/open-editor`),
    onSuccess: ({ path }) => {
      toast.success('VS Code opened', { description: path })
    },
    onError: (error: Error) => {
      toast.error(`Could not open VS Code: ${error.message}`, { duration: READING_TIME_MS })
    },
  })
}
