import { readFileSync } from 'node:fs'
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import { renderHook, act } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { createElement, type ReactNode } from 'react'
import { useTaskSSE } from '../use-task-sse'
import { useTaskUIStore } from '../../stores/task-ui-store'

// ---------------------------------------------------------------------------
// Mocks
// ---------------------------------------------------------------------------

vi.mock('@/lib/auth', () => ({
  getAuthToken: vi.fn(() => 'test-token'),
}))

let idCounter = 0
vi.mock('@/lib/utils', () => ({
  generateId: vi.fn(() => `mock-id-${++idCounter}`),
  cn: (...args: unknown[]) => args.filter(Boolean).join(' '),
}))

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

function createTestQueryClient() {
  return new QueryClient({
    defaultOptions: {
      queries: { retry: false, gcTime: 0 },
      mutations: { retry: false },
    },
  })
}

function createWrapper(queryClient: QueryClient) {
  return function Wrapper({ children }: { children: ReactNode }) {
    return createElement(QueryClientProvider, { client: queryClient }, children)
  }
}

/** Retrieves the most-recently created MockEventSource instance. */
function getLatestEventSource() {
  const instances = (EventSource as unknown as { instances: Array<{
    url: string
    readyState: number
    simulateOpen: () => void
    simulateMessage: (type: string, data: string) => void
    simulateError: () => void
    onerror: ((event: Event) => void) | null
    close: () => void
  }> }).instances
  return instances[instances.length - 1]
}

const countStreams = () => (EventSource as unknown as { instances: unknown[] }).instances.length

type ServerEvent = [type: string, data: object]

/** Sends events on the latest stream as a browser does: one named `error` also fires `onerror`, and a closed stream delivers nothing. */
function serverSends(...events: ServerEvent[]) {
  const es = getLatestEventSource()
  act(() => {
    if (es.readyState === 0) es.simulateOpen()
    for (const [type, data] of events) {
      if (es.readyState === 2) return
      es.simulateMessage(type, JSON.stringify(data))
      if (type === 'error') es.onerror?.(new MessageEvent('error', { data: JSON.stringify(data) }))
    }
  })
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

describe('useTaskSSE', () => {
  let queryClient: QueryClient

  beforeEach(() => {
    queryClient = createTestQueryClient()
    idCounter = 0
    vi.useFakeTimers()
  })

  afterEach(() => {
    vi.useRealTimers()
  })

  // ========================================================================
  // Connection management
  // ========================================================================

  it('creates EventSource with correct URL including token', () => {
    const wrapper = createWrapper(queryClient)
    renderHook(() => useTaskSSE({ taskId: 'task-1', enabled: true }), { wrapper })

    const es = getLatestEventSource()
    expect(es).toBeDefined()
    expect(es.url).toContain('/api/tasks/task-1/logs')
    expect(es.url).toContain('token=test-token')
  })

  it('transitions connection status: disconnected -> connecting -> connected', () => {
    const wrapper = createWrapper(queryClient)
    const { result } = renderHook(
      () => useTaskSSE({ taskId: 'task-1', enabled: true }),
      { wrapper },
    )

    // After creating EventSource but before onopen: connecting
    expect(result.current.connectionStatus).toBe('connecting')

    // Simulate the connection opening
    const es = getLatestEventSource()
    act(() => {
      es.simulateOpen()
    })

    expect(result.current.connectionStatus).toBe('connected')
  })

  it('does not create EventSource when enabled is false', () => {
    const wrapper = createWrapper(queryClient)
    renderHook(
      () => useTaskSSE({ taskId: 'task-1', enabled: false }),
      { wrapper },
    )

    const instances = (EventSource as unknown as { instances: unknown[] }).instances
    expect(instances.length).toBe(0)
  })

  it('does not create EventSource when taskId is empty', () => {
    const wrapper = createWrapper(queryClient)
    renderHook(
      () => useTaskSSE({ taskId: '', enabled: true }),
      { wrapper },
    )

    const instances = (EventSource as unknown as { instances: unknown[] }).instances
    expect(instances.length).toBe(0)
  })

  it('disconnect closes EventSource and sets status to disconnected', () => {
    const wrapper = createWrapper(queryClient)
    const { result } = renderHook(
      () => useTaskSSE({ taskId: 'task-1', enabled: true }),
      { wrapper },
    )

    const es = getLatestEventSource()
    act(() => { es.simulateOpen() })
    expect(result.current.connectionStatus).toBe('connected')

    act(() => { result.current.disconnect() })
    expect(result.current.connectionStatus).toBe('disconnected')
    expect(es.readyState).toBe(2) // CLOSED
  })

  // ========================================================================
  // Event handling: log
  // ========================================================================

  it('adds log entry to Zustand store on log event', () => {
    const wrapper = createWrapper(queryClient)
    const { result } = renderHook(
      () => useTaskSSE({ taskId: 'task-1', enabled: true }),
      { wrapper },
    )

    const es = getLatestEventSource()
    act(() => {
      es.simulateOpen()
      es.simulateMessage('log', JSON.stringify({
        timestamp: '2026-01-01T00:00:00Z',
        level: 'info',
        message: 'Hello world',
      }))
    })

    expect(result.current.logs).toHaveLength(1)
    expect(result.current.logs[0]).toMatchObject({
      level: 'info',
      message: 'Hello world',
      timestamp: '2026-01-01T00:00:00Z',
    })
  })

  // ========================================================================
  // Event handling: status
  // ========================================================================

  it('calls onStatusChange callback on status event', () => {
    const onStatusChange = vi.fn()
    const wrapper = createWrapper(queryClient)
    renderHook(
      () => useTaskSSE({ taskId: 'task-1', enabled: true, onStatusChange }),
      { wrapper },
    )

    const es = getLatestEventSource()
    act(() => {
      es.simulateOpen()
      es.simulateMessage('status', JSON.stringify({ status: 'review' }))
    })

    expect(onStatusChange).toHaveBeenCalledWith('review')
  })

  // ========================================================================
  // Event handling: timeout_warning
  // ========================================================================

  it('calls onTimeoutWarning callback on timeout_warning event', () => {
    const onTimeoutWarning = vi.fn()
    const wrapper = createWrapper(queryClient)
    renderHook(
      () => useTaskSSE({ taskId: 'task-1', enabled: true, onTimeoutWarning }),
      { wrapper },
    )

    const es = getLatestEventSource()
    act(() => {
      es.simulateOpen()
      es.simulateMessage('timeout_warning', JSON.stringify({
        message: 'Agent will timeout',
        expires_at: '2026-01-01T01:00:00Z',
      }))
    })

    expect(onTimeoutWarning).toHaveBeenCalledWith('Agent will timeout', '2026-01-01T01:00:00Z')
  })

  // ========================================================================
  // Event handling: awaiting_review
  // ========================================================================

  it('adds special log entry with level agent on awaiting_review event', () => {
    const wrapper = createWrapper(queryClient)
    const { result } = renderHook(
      () => useTaskSSE({ taskId: 'task-1', enabled: true }),
      { wrapper },
    )

    const es = getLatestEventSource()
    act(() => {
      es.simulateOpen()
      es.simulateMessage('awaiting_review', JSON.stringify({
        message: 'Please review my changes',
      }))
    })

    expect(result.current.logs).toHaveLength(1)
    expect(result.current.logs[0]).toMatchObject({
      level: 'agent',
      message: 'Please review my changes',
    })
  })

  // ========================================================================
  // Event handling: complete
  // ========================================================================

  it('calls onComplete, and does NOT reconnect when the server ends the stream of a done task', () => {
    const onComplete = vi.fn()
    const wrapper = createWrapper(queryClient)
    const { result } = renderHook(
      () => useTaskSSE({ taskId: 'task-1', enabled: true, onComplete }),
      { wrapper },
    )

    const es = getLatestEventSource()
    act(() => {
      es.simulateOpen()
      es.simulateMessage('status', JSON.stringify({ status: 'done' }))
      es.simulateMessage('complete', JSON.stringify({ pr_url: 'https://github.com/pull/1' }))
    })

    expect(onComplete).toHaveBeenCalledWith('https://github.com/pull/1')

    act(() => {
      es.simulateError()
      vi.advanceTimersByTime(5000)
    })
    expect(result.current.connectionStatus).toBe('disconnected')
    expect(countStreams()).toBe(1)
  })

  // ========================================================================
  // Event handling: error data event
  // ========================================================================

  it('calls onError callback on error data event', () => {
    const onError = vi.fn()
    const wrapper = createWrapper(queryClient)
    renderHook(
      () => useTaskSSE({ taskId: 'task-1', enabled: true, onError }),
      { wrapper },
    )

    const es = getLatestEventSource()
    act(() => {
      es.simulateOpen()
      es.simulateMessage('error', JSON.stringify({
        message: 'Something failed',
        code: 'AGENT_ERROR',
      }))
    })

    expect(onError).toHaveBeenCalledWith('Something failed')
  })

  it('does NOT call onError when error code is CANCELLED', () => {
    const onError = vi.fn()
    const wrapper = createWrapper(queryClient)
    renderHook(
      () => useTaskSSE({ taskId: 'task-1', enabled: true, onError }),
      { wrapper },
    )

    const es = getLatestEventSource()
    act(() => {
      es.simulateOpen()
      es.simulateMessage('error', JSON.stringify({
        message: 'Task was cancelled',
        code: 'CANCELLED',
      }))
    })

    expect(onError).not.toHaveBeenCalled()
  })

  describe('a task the user canceled', () => {
    /** Sends the events to a connected hook and returns what `onError` was told. */
    function errorsOf(...events: [type: string, data: object][]) {
      const onError = vi.fn()
      renderHook(() => useTaskSSE({ taskId: 'task-1', enabled: true, onError }), { wrapper: createWrapper(queryClient) })
      const es = getLatestEventSource()
      act(() => {
        es.simulateOpen()
        for (const [type, data] of events) es.simulateMessage(type, JSON.stringify(data))
      })
      return onError.mock.calls.flat()
    }

    // Live, the server sends the error first
    it.each(['Task canceled by user', 'Agent run canceled by user'])('is not an error while connected: %s', (message) => {
      expect(errorsOf(['status', { status: 'coding' }], ['error', { message }])).toEqual([])
    })

    // On opening a canceled task, its status comes first. The message is why it last failed, or a default.
    it.each(['Task canceled by user', 'Task canceled by user (agent not running)', 'Task failed', 'tests broke'])(
      'is not an error when its history is replayed: %s',
      (message) => {
        expect(errorsOf(['status', { status: 'canceled' }], ['error', { message }])).toEqual([])
      },
    )

    it('still reports a failure, live, replayed, or of a run started after the cancellation', () => {
      const error: [string, object] = ['error', { message: 'tests broke' }]
      expect(errorsOf(['status', { status: 'coding' }], error)).toEqual(['tests broke'])
      expect(errorsOf(['status', { status: 'failed' }], error)).toEqual(['tests broke'])
      expect(errorsOf(['status', { status: 'canceled' }], ['status', { status: 'planning' }], error)).toEqual(['tests broke'])
    })

    it('is told apart by texts the server still has', () => {
      const source = (file: string) => readFileSync(`../server-rs/src/${file}`, 'utf8')
      expect(source('routes/tasks.rs')).toContain('emit_error(&id, "Task canceled by user")')
      expect(source('services/spec_chain_service.rs')).toContain('RUN_CANCELED: &str = "Agent run canceled by user"')
    })
  })

  // ========================================================================
  // Event handling: pr_comment
  // ========================================================================

  it('calls onPRComment callback on pr_comment event', () => {
    const onPRComment = vi.fn()
    const wrapper = createWrapper(queryClient)
    renderHook(
      () => useTaskSSE({ taskId: 'task-1', enabled: true, onPRComment }),
      { wrapper },
    )

    const es = getLatestEventSource()
    const mockComment = { id: 1, body: 'Looks good', author: { login: 'user1' } }
    act(() => {
      es.simulateOpen()
      es.simulateMessage('pr_comment', JSON.stringify({ comment: mockComment }))
    })

    expect(onPRComment).toHaveBeenCalledWith(mockComment)
  })

  // ========================================================================
  // Event handling: chat_message
  // ========================================================================

  it('calls onChatMessage callback on chat_message event', () => {
    const onChatMessage = vi.fn()
    const wrapper = createWrapper(queryClient)
    renderHook(
      () => useTaskSSE({ taskId: 'task-1', enabled: true, onChatMessage }),
      { wrapper },
    )

    const es = getLatestEventSource()
    const chatEvent = { id: 'msg-1', role: 'assistant', content: 'Hello', timestamp: '2026-01-01T00:00:00Z' }
    act(() => {
      es.simulateOpen()
      es.simulateMessage('chat_message', JSON.stringify(chatEvent))
    })

    expect(onChatMessage).toHaveBeenCalledWith(chatEvent)
  })

  // ========================================================================
  // Event handling: tool_activity
  // ========================================================================

  it('calls onToolActivity callback on tool_activity event', () => {
    const onToolActivity = vi.fn()
    const wrapper = createWrapper(queryClient)
    renderHook(
      () => useTaskSSE({ taskId: 'task-1', enabled: true, onToolActivity }),
      { wrapper },
    )

    const es = getLatestEventSource()
    const toolEvent = { id: 'tool-1', name: 'read_file', summary: 'Reading file.ts', status: 'running', timestamp: '2026-01-01T00:00:00Z' }
    act(() => {
      es.simulateOpen()
      es.simulateMessage('tool_activity', JSON.stringify(toolEvent))
    })

    expect(onToolActivity).toHaveBeenCalledWith(toolEvent)
  })

  // ========================================================================
  // Reconnection behavior
  // ========================================================================

  it('reconnects after 3 seconds on connection error without terminal event', () => {
    const wrapper = createWrapper(queryClient)
    const { result } = renderHook(
      () => useTaskSSE({ taskId: 'task-1', enabled: true }),
      { wrapper },
    )

    const es = getLatestEventSource()
    act(() => { es.simulateOpen() })
    expect(result.current.connectionStatus).toBe('connected')

    // Simulate connection error (not a terminal data event)
    act(() => { es.simulateError() })
    expect(result.current.connectionStatus).toBe('error')

    const instancesBefore = (EventSource as unknown as { instances: unknown[] }).instances.length

    // Advance timers past the 3s reconnect delay
    act(() => { vi.advanceTimersByTime(3000) })

    const instancesAfter = (EventSource as unknown as { instances: unknown[] }).instances.length
    // A new EventSource should have been created for reconnection
    expect(instancesAfter).toBeGreaterThan(instancesBefore)
  })

  describe('after a run ends', () => {
    const status = (name: string): ServerEvent => ['status', { status: name }]
    const error: ServerEvent = ['error', { message: 'tests broke' }]

    function connect() {
      const onError = vi.fn()
      const onChatMessage = vi.fn()
      const { result } = renderHook(() => useTaskSSE({ taskId: 'task-1', enabled: true, onError, onChatMessage }), {
        wrapper: createWrapper(queryClient),
      })
      return { onError, onChatMessage, connection: () => result.current.connectionStatus }
    }

    /** The server ends the stream, or the connection drops. */
    const endStream = () => act(() => getLatestEventSource().simulateError())
    const wait = (ms: number) => act(() => void vi.advanceTimersByTime(ms))

    // In the order the server sends them
    it.each<[string, ServerEvent[]]>([
      ['a change request, or a PR, failed', [error, status('awaiting_review')]],
      ['the user canceled a change request', [['error', { message: 'Agent run canceled by user' }], status('awaiting_review')]],
      ['the PR has conflicts', [status('merge_conflicts'), error]],
      ['the PR was created', [['complete', { pr_url: 'https://github.com/pull/1' }], status('pr_created')]],
      ['the task failed', [error, status('failed')]],
    ])('brings the next run on the same stream: %s', (_, ending) => {
      const { onChatMessage, connection } = connect()
      serverSends(status('coding'), ...ending)
      serverSends(status('coding'), ['chat_message', { id: 'm1', role: 'assistant', content: 'On it' }])

      expect(onChatMessage).toHaveBeenCalledTimes(1)
      expect(connection()).toBe('connected')
      wait(60_000)
      expect(countStreams()).toBe(1)
    })

    it('reconnects when the stream drops and the task can go on, without reporting the old error again', () => {
      const { onError, connection } = connect()
      serverSends(status('coding'), error, status('awaiting_review'))
      endStream()
      wait(3000)
      expect(countStreams()).toBe(2)
      serverSends(status('awaiting_review'))
      expect(connection()).toBe('connected')
      expect(onError.mock.calls).toEqual([['tests broke']])

      // But a run that failed while it was disconnected is reported
      endStream()
      wait(3000)
      serverSends(status('failed'), ['error', { message: 'no disk space' }])
      expect(onError.mock.calls).toEqual([['tests broke'], ['no disk space']])
    })

    it.each(['failed', 'canceled'])('does NOT reconnect when the server ends the stream of a %s task', (name) => {
      const { onError, connection } = connect()
      serverSends(status(name), error)
      endStream()
      wait(60_000)
      expect(countStreams()).toBe(1)
      expect(connection()).toBe('disconnected')
      expect(onError).toHaveBeenCalledTimes(name === 'failed' ? 1 : 0)
    })
  })

  // The chat keeps each stop in its history, canceled ones included: the toast is only for failures
  it('tells onErrorEvent of every error, and whether the user canceled', () => {
    const onErrorEvent = vi.fn()
    renderHook(() => useTaskSSE({ taskId: 'task-1', enabled: true, onErrorEvent }), { wrapper: createWrapper(queryClient) })
    serverSends(
      ['status', { status: 'coding' }],
      ['error', { message: 'Task canceled by user' }],
      ['status', { status: 'canceled' }],
      ['error', { message: 'tests broke' }], // The history of a canceled task: why it last stopped
      ['status', { status: 'coding' }],
      ['error', { message: 'tests broke' }],
    )
    expect(onErrorEvent.mock.calls.flat()).toEqual([
      { message: 'Task canceled by user', canceled: true, replayed: false },
      { message: 'tests broke', canceled: true, replayed: false },
      { message: 'tests broke', canceled: false, replayed: false },
    ])
  })

  // Where earlier runs stopped, replayed when the task is opened: news to the chat, not a failure
  it('tells onErrorEvent of a replayed error, with its status, and does not report it', () => {
    const onError = vi.fn()
    const onErrorEvent = vi.fn()
    const onOpen = vi.fn()
    renderHook(() => useTaskSSE({ taskId: 'task-1', enabled: true, onError, onErrorEvent, onOpen }), {
      wrapper: createWrapper(queryClient),
    })
    const invalidate = vi.spyOn(queryClient, 'invalidateQueries')
    serverSends(
      ['error', { message: 'Task canceled by user', replayed: true, status: 'canceled' }],
      ['error', { message: 'tests broke', replayed: true, status: 'failed' }],
      ['error', { message: 'no status stored', replayed: true }],
    )
    act(() => void vi.advanceTimersByTime(1000))
    expect(onOpen).toHaveBeenCalledTimes(1)
    expect(onErrorEvent.mock.calls.flat()).toEqual([
      { message: 'Task canceled by user', canceled: true, replayed: true, status: 'canceled' },
      { message: 'tests broke', canceled: false, replayed: true, status: 'failed' },
      { message: 'no status stored', canceled: false, replayed: true, status: undefined },
    ])
    expect(onError).not.toHaveBeenCalled()
    // Nothing changed: no refetch
    expect(invalidate).not.toHaveBeenCalled()
  })

  describe('connectionLost', () => {
    function connect(taskId = 'task-1') {
      const { result, unmount } = renderHook(() => useTaskSSE({ taskId, enabled: true }), {
        wrapper: createWrapper(queryClient),
      })
      return { lost: () => result.current.connectionLost, unmount }
    }
    const drop = () => act(() => getLatestEventSource().simulateError())
    const wait = (ms: number) => act(() => void vi.advanceTimersByTime(ms))

    it('is false while it connects and once connected', () => {
      const { lost } = connect()
      expect(lost()).toBe(false)
      serverSends(['status', { status: 'coding' }])
      expect(lost()).toBe(false)
    })

    it('stays true from a dropped connection, through the tries that fail, until a stream opens again', () => {
      const { lost } = connect()
      serverSends(['status', { status: 'coding' }])
      drop()
      expect(lost()).toBe(true)
      wait(3000)
      expect(countStreams()).toBe(2)
      expect(lost()).toBe(true) // Connecting again is not connected
      drop()
      wait(3000)
      expect(lost()).toBe(true)
      act(() => getLatestEventSource().simulateOpen())
      expect(lost()).toBe(false)
    })

    it('is false when the server ends the stream of a finished task, and when the view goes', () => {
      const finished = connect()
      serverSends(['status', { status: 'done' }])
      drop()
      expect(finished.lost()).toBe(false)
      finished.unmount()

      const other = connect('task-2')
      drop()
      expect(other.lost()).toBe(true)
      other.unmount()
      const again = connect('task-2')
      expect(again.lost()).toBe(false)
    })
  })

  // ========================================================================
  // Utility methods
  // ========================================================================

  it('clearLogs removes logs from Zustand store', () => {
    const wrapper = createWrapper(queryClient)
    const { result } = renderHook(
      () => useTaskSSE({ taskId: 'task-1', enabled: true }),
      { wrapper },
    )

    const es = getLatestEventSource()
    act(() => {
      es.simulateOpen()
      es.simulateMessage('log', JSON.stringify({ timestamp: '2026-01-01T00:00:00Z', level: 'info', message: 'Test' }))
    })
    expect(result.current.logs).toHaveLength(1)

    act(() => { result.current.clearLogs() })
    expect(result.current.logs).toHaveLength(0)
  })

  it('addLog manually adds a log entry', () => {
    const wrapper = createWrapper(queryClient)
    const { result } = renderHook(
      () => useTaskSSE({ taskId: 'task-1', enabled: true }),
      { wrapper },
    )

    act(() => {
      result.current.addLog({
        timestamp: '2026-01-01T00:00:00Z',
        level: 'user',
        message: 'Manual log',
      })
    })

    expect(result.current.logs).toHaveLength(1)
    expect(result.current.logs[0]).toMatchObject({
      level: 'user',
      message: 'Manual log',
    })
  })

  it('reconnect creates a new EventSource connection', () => {
    const wrapper = createWrapper(queryClient)
    const { result } = renderHook(
      () => useTaskSSE({ taskId: 'task-1', enabled: true }),
      { wrapper },
    )

    const instancesBefore = (EventSource as unknown as { instances: unknown[] }).instances.length

    act(() => { result.current.reconnect() })

    const instancesAfter = (EventSource as unknown as { instances: unknown[] }).instances.length
    expect(instancesAfter).toBeGreaterThan(instancesBefore)
  })
})
