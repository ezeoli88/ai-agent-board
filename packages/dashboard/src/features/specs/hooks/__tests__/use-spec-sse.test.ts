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
