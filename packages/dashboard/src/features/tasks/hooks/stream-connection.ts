import { useSyncExternalStore } from 'react'

/** The event streams that lost the server and try again, with the task each one is about. */
const lostStreams = new Map<object, string>()
const listeners = new Set<() => void>()

/** Says whether `stream` lost the server: the task it is about, or null once it is back or gone. */
export function setStreamLost(stream: object, taskId: string | null) {
  if ((lostStreams.get(stream) ?? null) === taskId) return
  if (taskId === null) lostStreams.delete(stream)
  else lostStreams.set(stream, taskId)
  listeners.forEach((listener) => listener())
}

function subscribe(listener: () => void) {
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
  }
}

/**
 * True while the event stream of the task lost the server and tries again: what is on screen may
 * be out of date, and its actions would not reach the server.
 */
export function useTaskStreamLost(taskId: string | null | undefined): boolean {
  return useSyncExternalStore(
    subscribe,
    () => !!taskId && [...lostStreams.values()].includes(taskId),
    () => false,
  )
}
