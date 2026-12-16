import { partialMatchKey, type QueryClient, type QueryKey } from '@tanstack/react-query'
import { taskKeys } from './query-keys'

/**
 * How long a refresh waits for the other news of the same change. The server tells of one change
 * in several ways, a few milliseconds apart: the answer to the action, the task's `status` or
 * `error` event, and `data-change` on /api/events. Each refetched on its own, canceling the
 * refetch before it: two to five requests of the task, and of the board, for one change.
 */
export const REFRESH_DELAY_MS = 50

interface PendingRefresh {
  keys: QueryKey[]
  done: Promise<void>
}

const pending = new WeakMap<QueryClient, PendingRefresh>()

/**
 * Refetches the active queries under `keys`, once for everything asked within
 * {@link REFRESH_DELAY_MS}: each query once, also when a key covers another. It starts after the
 * last news it gathers, so it brings that change too; news after it starts brings another refetch.
 * The promise settles when the queries are up to date.
 */
export function refreshQueries(queryClient: QueryClient, keys: QueryKey[]): Promise<void> {
  let refresh = pending.get(queryClient)
  if (!refresh) {
    const next: PendingRefresh = { keys: [], done: Promise.resolve() }
    next.done = new Promise((resolve) => {
      setTimeout(() => {
        pending.delete(queryClient)
        const refetches = withoutCovered(next.keys).map((queryKey) => queryClient.invalidateQueries({ queryKey }))
        Promise.all(refetches).then(() => resolve(), () => resolve())
      }, REFRESH_DELAY_MS)
    })
    pending.set(queryClient, next)
    refresh = next
  }
  refresh.keys.push(...keys)
  return refresh.done
}

/** The keys that no other one covers (`lists()` covers each list), each once. */
function withoutCovered(keys: QueryKey[]): QueryKey[] {
  const kept: QueryKey[] = []
  for (const key of keys) {
    if (kept.some((other) => partialMatchKey(key, other))) continue
    const uncovered = kept.filter((other) => !partialMatchKey(other, key))
    kept.splice(0, kept.length, ...uncovered, key)
  }
  return kept
}

/**
 * Refreshes a task and the task lists. Return the promise from a mutation's callback to keep
 * it pending until the card is up to date: its buttons stay disabled while they are stale.
 */
export function invalidateTask(queryClient: QueryClient, taskId: string) {
  return refreshQueries(queryClient, [taskKeys.detail(taskId), taskKeys.lists()])
}

/** What the server changed when it says a task changed: the task, its diff and the lists. */
export function refreshTaskChange(queryClient: QueryClient, taskId?: string) {
  const keys: QueryKey[] = [taskKeys.lists()]
  if (taskId) keys.push(taskKeys.detail(taskId), taskKeys.changes(taskId))
  return refreshQueries(queryClient, keys)
}
