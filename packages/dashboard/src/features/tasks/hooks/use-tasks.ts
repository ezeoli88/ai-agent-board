'use client'

import { useQuery } from '@tanstack/react-query'
import { taskKeys } from './query-keys'
import { tasksApi } from '@/lib/api-client'
import {
  useDataChannelOpen,
  POLL_WHILE_CONNECTED_MS,
  POLL_WHILE_DISCONNECTED_MS,
} from '@/hooks/use-data-invalidation'
import type { TaskStatus } from '../types'

export interface TaskFilters {
  status?: TaskStatus[]
  search?: string
  repository_id?: string
  /** Only the chain tasks of this spec (PR card last). */
  spec_id?: string
}

const ACTIVE_STATUSES = ['refining', 'approved', 'planning', 'in_progress', 'coding'] as const

export interface UseTasksOptions {
  enabled?: boolean
}

export function useTasks(filters: TaskFilters = {}, options: UseTasksOptions = {}) {
  const channelOpen = useDataChannelOpen()
  return useQuery({
    queryKey: taskKeys.list(filters),
    queryFn: () => tasksApi.getAll(filters),
    enabled: options.enabled ?? true,
    staleTime: 30_000, // 30 seconds
    // The global /api/events channel (useDataInvalidation) tells of each change, the end of a
    // run included. While a task runs, the list still asks now and then, in case an event is
    // lost, and often while that channel is down.
    refetchInterval: (query) => {
      const tasks = query.state.data
      if (!tasks?.some(t => ACTIVE_STATUSES.includes(t.status as typeof ACTIVE_STATUSES[number]))) {
        return false
      }
      return channelOpen ? POLL_WHILE_CONNECTED_MS : POLL_WHILE_DISCONNECTED_MS
    },
  })
}
