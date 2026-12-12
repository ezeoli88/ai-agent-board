'use client'

import { useEffect, useCallback, useRef, useState } from 'react'
import { useQueryClient } from '@tanstack/react-query'
import { generateId } from '@/lib/utils'
import { getAuthToken } from '@/lib/auth'
import { specKeys } from './query-keys'
import type { ChatMessageEvent, ToolActivityEvent } from '@dash-agent/shared'

export type SpecSSEConnectionStatus = 'disconnected' | 'connecting' | 'connected' | 'error'

export interface SpecLogEntry {
  id: string
  timestamp: string
  level: string
  message: string
  data?: unknown
}

interface UseSpecSSEOptions {
  specId: string
  enabled?: boolean
  /**
   * The spec's status from the server. When it becomes `generating` after the
   * previous stream has ended (the server closes it once a run is over), the
   * hook opens a new one so the new run's output reaches the chat.
   */
  status?: string
}

interface UseSpecSSEReturn {
  logs: SpecLogEntry[]
  chatMessages: ChatMessageEvent[]
  toolActivities: ToolActivityEvent[]
  connectionStatus: SpecSSEConnectionStatus
  isAgentRunning: boolean
  clearLogs: () => void
}

/**
 * Streams a spec's agent output. On every connection the server replays the
 * latest run's events (chat, tool activity, logs: those after its last
 * `status: generating`), then the current status, so `logs` always shows one
 * run: the replay replaces what is on screen, and a run that starts on an
 * open stream starts a fresh log list.
 */
export function useSpecSSE({ specId, enabled = true, status }: UseSpecSSEOptions): UseSpecSSEReturn {
  const queryClient = useQueryClient()
  const [logs, setLogs] = useState<SpecLogEntry[]>([])
  const [chatMessages, setChatMessages] = useState<ChatMessageEvent[]>([])
  const [toolActivities, setToolActivities] = useState<ToolActivityEvent[]>([])
  const [connectionStatus, setConnectionStatus] = useState<SpecSSEConnectionStatus>('disconnected')
  const [isAgentRunning, setIsAgentRunning] = useState(false)

  const eventSourceRef = useRef<EventSource | null>(null)
  const reconnectTimeoutRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const receivedTerminalEventRef = useRef(false)
  // Set on each new connection: its first event replaces what is on screen,
  // because the server replays the latest run from its start. Replacing on the
  // first event, not on connect, avoids flashing an empty chat.
  const replaceOnNextEventRef = useRef(false)
  // The last spec status this connection reported (undefined until its first).
  const lastSpecStatusRef = useRef<string | undefined>(undefined)
  // Bumped to open a new stream after the previous one ended.
  const [connectionKey, setConnectionKey] = useState(0)
  const prevStatusRef = useRef(status)

  const invalidateSpecQueries = useCallback(() => {
    queryClient.invalidateQueries({ queryKey: specKeys.detail(specId) })
    queryClient.invalidateQueries({ queryKey: specKeys.lists() })
  }, [queryClient, specId])

  const clearLogs = useCallback(() => {
    setLogs([])
    setChatMessages([])
    setToolActivities([])
  }, [])

  // A run that starts after the stream ended (e.g. feedback on a ready spec)
  // needs a new stream. A stream that is still open (a draft spec) already
  // carries the new run's events, so it is kept. The earlier run's entries go
  // now, not on the new stream's first event as in a reconnect: they are not
  // this run's, and the agent can take a while to send something.
  useEffect(() => {
    const prev = prevStatusRef.current
    prevStatusRef.current = status
    if (status !== 'generating' || prev === 'generating') return
    const es = eventSourceRef.current
    if (!es || es.readyState === EventSource.CLOSED) {
      clearLogs()
      setConnectionKey((key) => key + 1)
    }
  }, [status, clearLogs])

  useEffect(() => {
    if (!enabled || !specId) {
      setConnectionStatus('disconnected')
      return
    }

    /** Clears the previous connection's entries before its replay is applied. */
    function startReplayIfNeeded() {
      if (!replaceOnNextEventRef.current) return
      replaceOnNextEventRef.current = false
      setLogs([])
      setChatMessages([])
      setToolActivities([])
    }

    function disconnect() {
      if (reconnectTimeoutRef.current) {
        clearTimeout(reconnectTimeoutRef.current)
        reconnectTimeoutRef.current = null
      }
      if (eventSourceRef.current) {
        eventSourceRef.current.close()
        eventSourceRef.current = null
      }
    }

    function connect() {
      disconnect()

      receivedTerminalEventRef.current = false
      replaceOnNextEventRef.current = true
      lastSpecStatusRef.current = undefined
      setConnectionStatus('connecting')

      const baseUrl = import.meta.env.VITE_API_BASE_URL || window.location.origin
      const authToken = getAuthToken()
      const tokenParam = authToken ? `?token=${encodeURIComponent(authToken)}` : ''
      const url = `${baseUrl}/api/specs/${specId}/logs${tokenParam}`

      try {
        const es = new EventSource(url)
        eventSourceRef.current = es

        es.onopen = () => {
          setConnectionStatus('connected')
        }

        // Handle 'log' event - new log entry from agent execution
        es.addEventListener('log', (event) => {
          try {
            const parsed = JSON.parse(event.data) as { timestamp: string; level: string; message: string; data?: unknown }
            startReplayIfNeeded()
            setLogs(prev => [...prev, {
              id: generateId(),
              timestamp: parsed.timestamp,
              level: parsed.level,
              message: parsed.message,
              data: parsed.data,
            }])
          } catch (e) {
            console.error('Failed to parse spec log event:', e)
          }
        })

        // Handle 'status' event - spec status changed
        es.addEventListener('status', (event) => {
          try {
            const parsed = JSON.parse(event.data) as { status: string }
            startReplayIfNeeded()
            const previous = lastSpecStatusRef.current
            lastSpecStatusRef.current = parsed.status
            // A new run on a stream that stayed open (e.g. Retry after a
            // failure): its log starts empty, as a new connection's would. The
            // first status of a connection follows its replay, so it is kept.
            if (parsed.status === 'generating' && previous !== undefined && previous !== 'generating') {
              setLogs([])
              // The earlier run's error or complete no longer applies: a stream
              // that drops during this run must reconnect.
              receivedTerminalEventRef.current = false
            }
            // The server sends the current status after each replay and on
            // every change, so it says whether an agent is running.
            setIsAgentRunning(parsed.status === 'generating')
            invalidateSpecQueries()
          } catch (e) {
            console.error('Failed to parse spec status event:', e)
          }
        })

        // Handle 'chat_message' event - chat message from agent or user
        es.addEventListener('chat_message', (event: MessageEvent) => {
          try {
            const data = JSON.parse(event.data) as ChatMessageEvent
            startReplayIfNeeded()
            setChatMessages(prev => [...prev, data])
            // Also add assistant messages to the log stream for visibility
            if (data.role === 'assistant' && data.content) {
              setLogs(prev => [...prev, {
                id: generateId(),
                timestamp: data.timestamp || new Date().toISOString(),
                level: 'agent',
                message: data.content,
              }])
            }
          } catch { /* ignore parse errors */ }
        })

        // Handle 'spec_ready' event - draft_spec has been updated
        es.addEventListener('spec_ready', () => {
          invalidateSpecQueries()
        })

        // Handle 'error' event - spec agent execution failed
        es.addEventListener('error', (event) => {
          try {
            const parsed = JSON.parse((event as MessageEvent).data) as { message: string; code?: string }
            startReplayIfNeeded()
            receivedTerminalEventRef.current = true
            setIsAgentRunning(false)
            // Add error to logs so user can see what went wrong
            setLogs(prev => [...prev, {
              id: generateId(),
              timestamp: new Date().toISOString(),
              level: 'error',
              message: parsed.message,
            }])
            invalidateSpecQueries()
          } catch {
            // Connection error, not a data error - handled by onerror
          }
        })

        // Handle 'tool_activity' event - tool call badge
        es.addEventListener('tool_activity', (event: MessageEvent) => {
          try {
            const data = JSON.parse(event.data) as ToolActivityEvent
            startReplayIfNeeded()
            setToolActivities(prev => [...prev, data])
          } catch { /* ignore parse errors */ }
        })

        // Handle 'complete' event - agent finished
        es.addEventListener('complete', () => {
          startReplayIfNeeded()
          receivedTerminalEventRef.current = true
          setIsAgentRunning(false)
          invalidateSpecQueries()
          es.close()
          setConnectionStatus('disconnected')
        })

        es.onerror = () => {
          es.close()
          // Don't reconnect if we received a terminal event
          if (receivedTerminalEventRef.current) {
            setConnectionStatus('disconnected')
            setIsAgentRunning(false)
            return
          }
          setConnectionStatus('error')
          // Auto-reconnect after 3 seconds
          reconnectTimeoutRef.current = setTimeout(() => {
            if (enabled) connect()
          }, 3000)
        }
      } catch (e) {
        console.error('Failed to create spec EventSource:', e)
        setConnectionStatus('error')
      }
    }

    connect()

    return () => {
      disconnect()
      setConnectionStatus('disconnected')
    }
  }, [specId, enabled, invalidateSpecQueries, connectionKey])

  return {
    logs,
    chatMessages,
    toolActivities,
    connectionStatus,
    isAgentRunning,
    clearLogs,
  }
}
