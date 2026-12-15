'use client'

import { useState, useCallback, useEffect, useRef } from 'react'
import { generateId } from '@/lib/utils'
import type { ChatMessageEvent, ToolActivityEvent } from '@dash-agent/shared'
import { useTaskSSE } from './use-task-sse'
import type { TaskStatus } from '../types'

export interface ChatEntry {
  type: 'message' | 'tool'
  data: ChatMessageEvent | ToolActivityEvent
  /** A message sent from here that no replay has brought yet. Its id is not the server's. */
  isLocal?: boolean
}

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
 * call as running, so the next run is told apart by its messages, or by what it runs.
 */
function isSameCall(entries: ChatEntry[], index: number, event: ToolActivityEvent): boolean {
  const { status, summary } = entries[index].data as ToolActivityEvent
  return status === 'running'
    && (!summary || summary === event.summary)
    && !entries.slice(index).some(e => e.type === 'message')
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

  const handleChatMessage = useCallback((event: ChatMessageEvent) => {
    if (isRepeated(event)) return
    setEntries(prev => {
      const entry: ChatEntry = { type: 'message', data: event }
      // The server never sends the user's messages live, only in a replay
      const sentIndex = event.role === 'user'
        ? prev.findIndex(e => e.isLocal && (e.data as ChatMessageEvent).content === event.content)
        : -1
      return sentIndex >= 0 ? prev.map((e, i) => (i === sentIndex ? entry : e)) : [...prev, entry]
    })
  }, [isRepeated])

  const handleToolActivity = useCallback((event: ToolActivityEvent) => {
    if (isRepeated(event)) return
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
  }, [isRepeated])

  const sse = useTaskSSE({
    taskId: options.taskId,
    enabled: options.enabled,
    onChatMessage: handleChatMessage,
    onToolActivity: handleToolActivity,
    onStatusChange: options.onStatusChange,
    onComplete: options.onComplete,
    onError: options.onError,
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
    setEntries(prev => [...prev, { type: 'message', data: event, isLocal: true }])
    return () => setEntries(prev => prev.filter(e => e.data.id !== event.id))
  }, [])

  return {
    entries,
    isConnected: sse.connectionStatus === 'connected',
    status: sse.connectionStatus,
    clearEntries: () => {
      receivedRef.current.clear()
      setEntries([])
    },
    addUserMessage,
  }
}
