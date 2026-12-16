'use client'

import { useMutation, useQueryClient } from '@tanstack/react-query'
import { invalidateTask } from './invalidate-task'
import { apiClient } from '@/lib/api-client'
import { toast } from 'sonner'

export function useStartTask() {
  const queryClient = useQueryClient()

  return useMutation({
    mutationFn: async (taskId: string) => {
      return apiClient.post<{ status: string; message: string }>(`/tasks/${taskId}/start`)
    },
    onSuccess: (_, taskId) => {
      toast.success('Task started')
      void invalidateTask(queryClient, taskId)
    },
    onError: (error: Error) => {
      toast.error(`Failed to start task: ${error.message}`)
    },
  })
}
