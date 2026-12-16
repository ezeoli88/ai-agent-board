'use client'

import { useMutation, useQueryClient } from '@tanstack/react-query'
import { taskKeys } from './query-keys'
import { refreshQueries } from './invalidate-task'
import { tasksApi } from '@/lib/api-client'
import type { CreateTaskInput, Task } from '../types'

export function useCreateTask() {
  const queryClient = useQueryClient()

  return useMutation({
    mutationFn: (data: CreateTaskInput): Promise<Task> => tasksApi.create(data),
    onSuccess: () => {
      // Invalidate all task lists to ensure fresh data
      void refreshQueries(queryClient, [taskKeys.lists()])
    },
  })
}
