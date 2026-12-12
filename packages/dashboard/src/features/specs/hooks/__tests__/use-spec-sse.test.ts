import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import { renderHook, act } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { createElement, type ReactNode } from 'react'
import { useSpecSSE } from '../use-spec-sse'

vi.mock('@/lib/auth', () => ({
  getAuthToken: vi.fn(() => 'test-token'),
}))

let idCounter = 0
vi.mock('@/lib/utils', () => ({
  generateId: vi.fn(() => `mock-id-${++idCounter}`),
  cn: (...args: unknown[]) => args.filter(Boolean).join(' '),
}))

interface FakeEventSource {
  url: string
  readyState: number
  simulateOpen: () => void
  simulateMessage: (type: string, data: string) => void
  simulateError: () => void
  close: () => void
}

function allEventSources(): FakeEventSource[] {
  return (EventSource as unknown as { instances: FakeEventSource[] }).instances
}

function latestEventSource(): FakeEventSource {
  const instances = allEventSources()
  return instances[instances.length - 1]
}

function createWrapper() {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false, gcTime: 0 } },
  })
  return function Wrapper({ children }: { children: ReactNode }) {
    return createElement(QueryClientProvider, { client: queryClient }, children)
  }
}

function chat(id: string, role: 'user' | 'assistant', content: string) {
  return JSON.stringify({ id, role, content, timestamp: '2026-12-11T10:00:00Z' })
}

function log(message: string) {
  return JSON.stringify({ timestamp: '2026-12-11T10:00:00Z', level: 'info', message })
}

function messages(logs: { message: string }[]): string[] {
  return logs.map((entry) => entry.message)
}

/** Plays what the server sends on connect for a spec whose run has ended. */
function replayFinishedRun(es: FakeEventSource) {
  es.simulateOpen()
  es.simulateMessage('chat_message', chat('m1', 'user', 'quiero migrar esto a java'))
  es.simulateMessage('chat_message', chat('m2', 'assistant', 'Here is the spec'))
  es.simulateMessage('status', JSON.stringify({ status: 'ready' }))
  es.simulateMessage('complete', JSON.stringify({ message: 'done' }))
  es.simulateError() // the server ends the stream after a terminal replay
}

describe('useSpecSSE', () => {
  beforeEach(() => {
    idCounter = 0
    vi.useFakeTimers()
  })

  afterEach(() => {
    vi.useRealTimers()
  })

  it('loads the chat history of a spec that is no longer generating', () => {
    const { result } = renderHook(
      () => useSpecSSE({ specId: 'spec-1', status: 'ready' }),
      { wrapper: createWrapper() },
    )

    const es = latestEventSource()
    expect(es?.url).toContain('/api/specs/spec-1/logs')

    act(() => replayFinishedRun(es))

    expect(result.current.chatMessages.map((m) => m.id)).toEqual(['m1', 'm2'])
    expect(result.current.isAgentRunning).toBe(false)
  })

  it('reports the agent running only while the server says the spec is generating', () => {
    const { result } = renderHook(
      () => useSpecSSE({ specId: 'spec-1', status: 'draft' }),
      { wrapper: createWrapper() },
    )
    const es = latestEventSource()

    act(() => {
      es.simulateOpen()
      es.simulateMessage('status', JSON.stringify({ status: 'draft' }))
    })
    expect(result.current.isAgentRunning).toBe(false)

    act(() => es.simulateMessage('status', JSON.stringify({ status: 'generating' })))
    expect(result.current.isAgentRunning).toBe(true)

    act(() => es.simulateMessage('status', JSON.stringify({ status: 'ready' })))
    expect(result.current.isAgentRunning).toBe(false)
  })

  it('does not duplicate history when it reconnects after a dropped connection', () => {
    const { result } = renderHook(
      () => useSpecSSE({ specId: 'spec-1', status: 'generating' }),
      { wrapper: createWrapper() },
    )

    const first = latestEventSource()
    act(() => {
      first.simulateOpen()
      first.simulateMessage('chat_message', chat('m1', 'user', 'hola'))
      first.simulateMessage('status', JSON.stringify({ status: 'generating' }))
      first.simulateError()
    })

    act(() => {
      vi.advanceTimersByTime(3000)
    })
    const second = latestEventSource()
    expect(second).not.toBe(first)

    // The server replays the whole history on every new connection.
    act(() => {
      second.simulateOpen()
      second.simulateMessage('chat_message', chat('m1', 'user', 'hola'))
      second.simulateMessage('chat_message', chat('m2', 'assistant', 'hi'))
      second.simulateMessage('status', JSON.stringify({ status: 'generating' }))
    })

    expect(result.current.chatMessages.map((m) => m.id)).toEqual(['m1', 'm2'])
  })

  it('keeps the old history on screen until the new connection sends its first event', () => {
    const { result } = renderHook(
      () => useSpecSSE({ specId: 'spec-1', status: 'generating' }),
      { wrapper: createWrapper() },
    )
    const first = latestEventSource()
    act(() => {
      first.simulateOpen()
      first.simulateMessage('chat_message', chat('m1', 'user', 'hola'))
      first.simulateError()
    })
    act(() => {
      vi.advanceTimersByTime(3000)
    })
    act(() => latestEventSource().simulateOpen())

    expect(result.current.chatMessages.map((m) => m.id)).toEqual(['m1'])
  })

  it('opens a new stream when a finished spec starts generating again', () => {
    const { result, rerender } = renderHook(
      ({ status }) => useSpecSSE({ specId: 'spec-1', status }),
      { wrapper: createWrapper(), initialProps: { status: 'ready' } },
    )
    const first = latestEventSource()
    act(() => replayFinishedRun(first))
    expect(allEventSources()).toHaveLength(1)

    // The user sent feedback: the server stored it and relaunched the agent.
    rerender({ status: 'generating' })

    const second = latestEventSource()
    expect(second).not.toBe(first)
    act(() => {
      second.simulateOpen()
      second.simulateMessage('chat_message', chat('m1', 'user', 'quiero migrar esto a java'))
      second.simulateMessage('chat_message', chat('m2', 'assistant', 'Here is the spec'))
      second.simulateMessage('chat_message', chat('m3', 'user', 'agrega tests'))
      second.simulateMessage('status', JSON.stringify({ status: 'generating' }))
    })

    expect(result.current.chatMessages.map((m) => m.id)).toEqual(['m1', 'm2', 'm3'])
    expect(result.current.isAgentRunning).toBe(true)
  })

  it("replaces the logs with the new stream's replay when it reopens on generating", () => {
    const { result, rerender } = renderHook(
      ({ status }) => useSpecSSE({ specId: 'spec-1', status }),
      { wrapper: createWrapper(), initialProps: { status: 'ready' } },
    )
    const first = latestEventSource()
    act(() => {
      first.simulateOpen()
      first.simulateMessage('log', log('Starting CLI agent: claude-code'))
      first.simulateMessage('chat_message', chat('m1', 'assistant', 'Generated 3 tasks'))
      first.simulateMessage('status', JSON.stringify({ status: 'ready' }))
      first.simulateMessage('complete', JSON.stringify({ message: 'Run finished' }))
      first.simulateError()
    })
    expect(messages(result.current.logs)).toEqual(['Starting CLI agent: claude-code', 'Generated 3 tasks'])

    // The automatic validation started: the server replays only that run.
    rerender({ status: 'generating' })
    const second = latestEventSource()
    act(() => {
      second.simulateOpen()
      second.simulateMessage('log', log('Starting CLI agent: claude-code'))
      second.simulateMessage('status', JSON.stringify({ status: 'generating' }))
    })

    expect(messages(result.current.logs)).toEqual(['Starting CLI agent: claude-code'])
  })

  it("clears the earlier run's log as soon as a new run opens a new stream", () => {
    const { result, rerender } = renderHook(
      ({ status }) => useSpecSSE({ specId: 'spec-1', status }),
      { wrapper: createWrapper(), initialProps: { status: 'ready' } },
    )
    const first = latestEventSource()
    act(() => {
      first.simulateOpen()
      first.simulateMessage('log', log('RUN 1'))
      first.simulateMessage('status', JSON.stringify({ status: 'ready' }))
      first.simulateMessage('complete', JSON.stringify({ message: 'Run finished' }))
      first.simulateError()
    })
    expect(messages(result.current.logs)).toEqual(['RUN 1'])

    rerender({ status: 'generating' })
    const second = latestEventSource()
    expect(second).not.toBe(first)
    // Open, but the agent has not said anything yet.
    act(() => second.simulateOpen())

    expect(result.current.logs).toEqual([])
  })

  it('keeps the log of a run through a reconnect until the new stream sends its first event', () => {
    const { result } = renderHook(
      () => useSpecSSE({ specId: 'spec-1', status: 'generating' }),
      { wrapper: createWrapper() },
    )
    const first = latestEventSource()
    act(() => {
      first.simulateOpen()
      first.simulateMessage('log', log('RUN 1 so far'))
      first.simulateError()
    })
    act(() => {
      vi.advanceTimersByTime(3000)
    })
    const second = latestEventSource()
    expect(second).not.toBe(first)
    act(() => second.simulateOpen())
    expect(messages(result.current.logs)).toEqual(['RUN 1 so far'])

    act(() => second.simulateMessage('log', log('RUN 1 replayed')))
    expect(messages(result.current.logs)).toEqual(['RUN 1 replayed'])
  })

  it('starts a fresh log list when a new run starts on a stream that stayed open', () => {
    const { result } = renderHook(
      () => useSpecSSE({ specId: 'spec-1', status: 'generating' }),
      { wrapper: createWrapper() },
    )
    const es = latestEventSource()
    act(() => {
      es.simulateOpen()
      es.simulateMessage('log', log('RUN 1 so far'))
      // The current status after the replay: not a new run.
      es.simulateMessage('status', JSON.stringify({ status: 'generating' }))
    })
    expect(messages(result.current.logs)).toEqual(['RUN 1 so far'])

    // The run fails; the stream stays open.
    act(() => {
      es.simulateMessage('error', JSON.stringify({ message: 'Generate output was invalid' }))
      es.simulateMessage('status', JSON.stringify({ status: 'failed' }))
    })
    expect(messages(result.current.logs)).toEqual(['RUN 1 so far', 'Generate output was invalid'])

    // Retry: a new run on the same stream.
    act(() => {
      es.simulateMessage('status', JSON.stringify({ status: 'generating' }))
      es.simulateMessage('log', log('RUN 2'))
    })
    expect(messages(result.current.logs)).toEqual(['RUN 2'])
  })

  it('reconnects when the stream drops during a retry that followed a failed run', () => {
    renderHook(() => useSpecSSE({ specId: 'spec-1', status: 'generating' }), {
      wrapper: createWrapper(),
    })
    const es = latestEventSource()
    act(() => {
      es.simulateOpen()
      es.simulateMessage('status', JSON.stringify({ status: 'generating' }))
      es.simulateMessage('error', JSON.stringify({ message: 'Generate output was invalid' }))
      es.simulateMessage('status', JSON.stringify({ status: 'failed' }))
      // Retry: a new run on the same stream.
      es.simulateMessage('status', JSON.stringify({ status: 'generating' }))
      es.simulateError()
    })

    act(() => {
      vi.advanceTimersByTime(3000)
    })

    expect(allEventSources()).toHaveLength(2)
  })

  it('keeps using the open stream when a draft spec starts generating', () => {
    const { rerender } = renderHook(
      ({ status }) => useSpecSSE({ specId: 'spec-1', status }),
      { wrapper: createWrapper(), initialProps: { status: 'draft' } },
    )
    const es = latestEventSource()
    act(() => {
      es.simulateOpen()
      es.simulateMessage('status', JSON.stringify({ status: 'draft' }))
    })

    rerender({ status: 'generating' })

    expect(allEventSources()).toHaveLength(1)
  })
})
