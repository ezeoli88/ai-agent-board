import { useEffect, useRef, useSyncExternalStore } from 'react'
import { useQueryClient } from '@tanstack/react-query'
import { getAuthToken } from '@/lib/auth'
import { refreshTaskChange } from '@/features/tasks/hooks/invalidate-task'
import { taskKeys } from '@/features/tasks/hooks/query-keys'
import { repoKeys } from '@/features/repos/hooks/query-keys'
import { specKeys } from '@/features/specs/hooks/query-keys'

// Whether /api/events is connected, for the lists that poll while work is in progress
let channelOpen = false
const channelListeners = new Set<() => void>()

function setChannelOpen(open: boolean) {
  if (channelOpen === open) return
  channelOpen = open
  channelListeners.forEach((listener) => listener())
}

function subscribeToChannel(listener: () => void) {
  channelListeners.add(listener)
  return () => {
    channelListeners.delete(listener)
  }
}

/** True while /api/events is connected: it tells of each change, so nothing needs to poll often. */
export function useDataChannelOpen(): boolean {
  return useSyncExternalStore(subscribeToChannel, () => channelOpen, () => false)
}

/** How often a list with work in progress asks again while /api/events is connected: a safety net for a lost event. */
export const POLL_WHILE_CONNECTED_MS = 60_000
/** How often it asks while /api/events is down, and changes come only that way. */
export const POLL_WHILE_DISCONNECTED_MS = 3_000

/**
 * Data change event pushed by the server when tasks or repos are mutated.
 * Matches the DataChangeEvent interface on the backend.
 */
interface DataChangeEvent {
  entity: 'task' | 'repo' | 'spec'
  action: 'created' | 'updated' | 'deleted'
  id?: string
}

/**
 * Connects to the global /api/events SSE endpoint and invalidates
 * TanStack Query caches when the server pushes data-change events.
 *
 * This ensures the dashboard reflects changes made via the API
 * (e.g., from an MCP client like Claude Code) without polling.
 *
 * Reconnection is handled automatically by the EventSource API.
 * If the connection fails, EventSource retries with an exponential backoff.
 */
export function useDataInvalidation() {
  const queryClient = useQueryClient()
  // Track the EventSource so we can close on cleanup even if queryClient changes
  const eventSourceRef = useRef<EventSource | null>(null)

  useEffect(() => {
    const baseUrl = import.meta.env.VITE_API_BASE_URL || window.location.origin
    const authToken = getAuthToken()
    const tokenParam = authToken ? `?token=${encodeURIComponent(authToken)}` : ''
    const url = `${baseUrl}/api/events${tokenParam}`

    const es = new EventSource(url)
    eventSourceRef.current = es

    // A reconnection may have missed changes: everything shown is fetched again, once
    let opened = false
    es.onopen = () => {
      setChannelOpen(true)
      if (opened) {
        void queryClient.invalidateQueries({ queryKey: taskKeys.all })
        void queryClient.invalidateQueries({ queryKey: specKeys.all })
        void queryClient.invalidateQueries({ queryKey: repoKeys.all })
      }
      opened = true
    }

    es.addEventListener('data-change', (event: MessageEvent) => {
      try {
        const data = JSON.parse(event.data) as DataChangeEvent

        if (data.entity === 'task') {
          // All task lists (any filter combination), and the task. The task's own stream and the
          // action's answer tell of the same change: one refetch for them all.
          void refreshTaskChange(queryClient, data.id)
        } else if (data.entity === 'repo') {
          // Invalidate all repo queries
          queryClient.invalidateQueries({ queryKey: repoKeys.lists() })
          if (data.id) {
            queryClient.invalidateQueries({ queryKey: repoKeys.detail(data.id) })
          }
        } else if (data.entity === 'spec') {
          // Invalidate all spec queries
          queryClient.invalidateQueries({ queryKey: specKeys.lists() })
          if (data.id) {
            queryClient.invalidateQueries({ queryKey: specKeys.detail(data.id) })
          }
        }
      } catch {
        // Ignore malformed events
      }
    })

    es.onerror = () => {
      // EventSource reconnects by itself. Until it does, the lists with work in progress poll.
      setChannelOpen(false)
    }

    return () => {
      es.close()
      eventSourceRef.current = null
      setChannelOpen(false)
    }
  }, [queryClient])
}
