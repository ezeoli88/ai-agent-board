'use client'

import { useState, useCallback, useEffect, useRef } from 'react'
import { generateId } from '@/lib/utils'
import type { ChatMessageEvent, ToolActivityEvent } from '@dash-agent/shared'
import { useTaskSSE, type SSEErrorNotice } from './use-task-sse'
import type { TaskStatus } from '../types'

/**
 * Where a run stopped: an `error` event of the stream. The task's `error` only says why it is
 * stopped now, and the server clears it when the task runs again.
 */
export interface RunStop {
  id: string
  message: string
  /** The user stopped it. */
  canceled: boolean
  /** What the task became, when the stream told: failed, canceled, merge_conflicts or awaiting_review. */
  status?: TaskStatus
}

export type ChatEntry =
  | {
      type: 'message' | 'tool'
      data: ChatMessageEvent | ToolActivityEvent
      /** A message sent from here that no replay has brought yet. Its id is not the server's. */
      isLocal?: boolean
    }
  | { type: 'stop'; data: RunStop; isLocal?: undefined }

/** The statuses a run stops in. The server sends one next to the error that says why. */
const STOP_STATUSES: readonly TaskStatus[] = ['failed', 'canceled', 'merge_conflicts', 'awaiting_review']

interface UseTaskChatOptions {
  taskId: string
  enabled: boolean
  taskStatus?: string
  onStatusChange?: (status: TaskStatus) => void
  onComplete?: (prUrl?: string) => void
  onError?: (message: string) => void
}

/**
 * True when a `running` event is about the tool call of the entry at `index`, not a new one with
 * its id: Codex numbers its items from `item_0` again on each run. A call that ended does not run
 * again, but Antigravity can report one as running more than once. A canceled run leaves its last
 * call as running, so the next run is told apart by its messages, where it stopped, or by what it runs.
 */
function isSameCall(entries: ChatEntry[], index: number, event: ToolActivityEvent): boolean {
  const { status, summary } = entries[index].data as ToolActivityEvent
  return status === 'running'
    && (!summary || summary === event.summary)
    && !entries.slice(index).some(e => e.type !== 'tool')
}

export function useTaskChat(options: UseTaskChatOptions) {
  const [entries, setEntries] = useState<ChatEntry[]>([])
  const receivedRef = useRef(new Set<string>())

  // Each connection replays the whole history, with the same ids and timestamps, so a
  // reconnection brings again what is on screen
  const isRepeated = useCallback((event: ChatMessageEvent | ToolActivityEvent) => {
    const key = [event.id, event.timestamp, 'status' in event ? event.status : ''].join(' ')
    if (receivedRef.current.has(key)) return true
    receivedRef.current.add(key)
    return false
  }, [])

  // Where the stream is, to place each stop: the stop status it told last, if nothing came after it
  const stopStatusRef = useRef<TaskStatus | null>(null)
  // A stop the stream told before the status it ended in
  const stopWithoutStatusRef = useRef<string | null>(null)

  // Each connection replays every stop of the task's history, in order, and a finished task's
  // ends with why it stopped. A stop is known by its text and how many stops with that text came
  // before it on its connection, so a new connection adds only the stops not on screen yet.
  const stopCountsRef = useRef(new Map<string, number>())
  const shownStopsRef = useRef(new Set<string>())

  const handleOpen = useCallback(() => {
    stopCountsRef.current.clear()
  }, [])

  const handleStatus = useCallback((status: TaskStatus) => {
    const stopsRun = STOP_STATUSES.includes(status)
    const stopId = stopWithoutStatusRef.current
    stopWithoutStatusRef.current = null
    if (!stopsRun) {
      stopStatusRef.current = null
      return
    }
    if (stopId) {
      setEntries(prev => prev.map(e => (e.type === 'stop' && e.data.id === stopId ? { ...e, data: { ...e.data, status } } : e)))
      return
    }
    stopStatusRef.current = status
  }, [])

  const handleStop = useCallback(({ message, canceled, replayed, status: storedStatus }: SSEErrorNotice) => {
    const status = storedStatus ?? stopStatusRef.current ?? undefined
    stopStatusRef.current = null
    const nth = stopCountsRef.current.get(message) ?? 0
    stopCountsRef.current.set(message, nth + 1)
    const key = `${nth} ${message}`
    if (shownStopsRef.current.has(key)) return
    shownStopsRef.current.add(key)
    const stop: RunStop = { id: generateId(), message, canceled, status }
    // A live stop can come before the status it ended in. A replayed one has it, if the history does.
    stopWithoutStatusRef.current = status || replayed ? null : stop.id
    setEntries(prev => [...prev, { type: 'stop', data: stop }])
  }, [])

  /** What came after a stop: the next status is not what that stop ended in. */
  const afterStop = useCallback(() => {
    stopStatusRef.current = null
    stopWithoutStatusRef.current = null
  }, [])

  const handleChatMessage = useCallback((event: ChatMessageEvent) => {
    if (isRepeated(event)) return
    afterStop()
    setEntries(prev => {
      const entry: ChatEntry = { type: 'message', data: event }
      // The server never sends the user's messages live, only in a replay
      const sentIndex = event.role === 'user'
        ? prev.findIndex(e => e.isLocal && (e.data as ChatMessageEvent).content === event.content)
        : -1
      return sentIndex >= 0 ? prev.map((e, i) => (i === sentIndex ? entry : e)) : [...prev, entry]
    })
  }, [isRepeated, afterStop])

  const handleToolActivity = useCallback((event: ToolActivityEvent) => {
    if (isRepeated(event)) return
    afterStop()
    setEntries(prev => {
      // If an entry with this tool id already exists, update its status: the last one, of the current run
      const existingIndex = prev.findLastIndex(
        e => e.type === 'tool' && (e.data as ToolActivityEvent).id === event.id && event.id !== ''
      )
      if (existingIndex >= 0 && (event.status !== 'running' || isSameCall(prev, existingIndex, event))) {
        const updated = [...prev]
        const existing = prev[existingIndex].data as ToolActivityEvent
        // Merge: preserve name and summary from the original tool_use event
        // tool_result events come with name='' and summary='done', which would wipe useful info
        updated[existingIndex] = {
          type: 'tool',
          data: {
            ...existing,
            status: event.status,
            name: event.name || existing.name,
            summary: event.status === 'error' ? (event.summary || existing.summary) : existing.summary,
          },
        }
        return updated
      }
      return [...prev, { type: 'tool', data: event }]
    })
  }, [isRepeated, afterStop])

  const sse = useTaskSSE({
    taskId: options.taskId,
    enabled: options.enabled,
    onChatMessage: handleChatMessage,
    onToolActivity: handleToolActivity,
    // `useTaskSSE` calls the latest callbacks it was given
    onStatusChange: (status) => {
      handleStatus(status)
      options.onStatusChange?.(status)
    },
    onComplete: options.onComplete,
    onError: options.onError,
    onErrorEvent: handleStop,
    onOpen: handleOpen,
  })

  // Reconnect SSE when task transitions from terminal → active (e.g., retry), if the server ended
  // the stream, as it does when a finished task is opened. An open one carries the new run.
  const prevStatusRef = useRef(options.taskStatus)
  useEffect(() => {
    const prev = prevStatusRef.current
    prevStatusRef.current = options.taskStatus

    const TERMINAL = ['done', 'failed', 'canceled']
    if (prev && TERMINAL.includes(prev) && options.taskStatus && !TERMINAL.includes(options.taskStatus) && options.taskStatus !== 'draft' && sse.connectionStatus === 'disconnected') {
      sse.reconnect()
    }
  }, [options.taskStatus, sse])

  /** Shows a message before the server has it. Returns what takes it back, for when the server refuses it. */
  const addUserMessage = useCallback((content: string) => {
    const event: ChatMessageEvent = {
      id: generateId(),
      role: 'user',
      content,
      timestamp: new Date().toISOString(),
    }
    afterStop()
    setEntries(prev => [...prev, { type: 'message', data: event, isLocal: true }])
    return () => setEntries(prev => prev.filter(e => e.data.id !== event.id))
  }, [afterStop])

  return {
    entries,
    isConnected: sse.connectionStatus === 'connected',
    status: sse.connectionStatus,
    /** The stream lost the server and tries again: a message sent now may not reach it. */
    connectionLost: sse.connectionLost,
    clearEntries: () => {
      receivedRef.current.clear()
      shownStopsRef.current.clear()
      afterStop()
      setEntries([])
    },
    addUserMessage,
  }
}
