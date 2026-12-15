import type { QueryClient } from '@tanstack/react-query'
import { taskKeys } from './query-keys'

/**
 * Refreshes a task and the task lists. Return the promise from a mutation's callback to keep
 * it pending until the card is up to date: its buttons stay disabled while they are stale.
 */
export function invalidateTask(queryClient: QueryClient, taskId: string) {
  return Promise.all([
    queryClient.invalidateQueries({ queryKey: taskKeys.detail(taskId) }),
    queryClient.invalidateQueries({ queryKey: taskKeys.lists() }),
  ])
}
