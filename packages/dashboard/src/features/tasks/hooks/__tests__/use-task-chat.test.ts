import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import { renderHook, act } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { createElement, type ReactNode } from 'react'
import { useTaskChat, type RunStop } from '../use-task-chat'
import type { ChatMessageEvent, ToolActivityEvent } from '@dash-agent/shared'

// ---------------------------------------------------------------------------
// Mocks
// ---------------------------------------------------------------------------

let idCounter = 0
vi.mock('@/lib/utils', () => ({
  generateId: vi.fn(() => `mock-id-${++idCounter}`),
  cn: (...args: unknown[]) => args.filter(Boolean).join(' '),
}))

// Store SSE callbacks so tests can invoke them directly
let sseCallbacks: {
  onChatMessage?: (event: ChatMessageEvent) => void
  onToolActivity?: (event: ToolActivityEvent) => void
  onStatusChange?: (status: string) => void
  onComplete?: (prUrl: string) => void
  onError?: (message: string) => void
  onErrorEvent?: (error: { message: string; canceled: boolean; replayed?: boolean; status?: string }) => void
  onOpen?: () => void
}

let connectionStatus = 'connected'
const mockReconnect = vi.fn()
const mockDisconnect = vi.fn()
const mockClearLogs = vi.fn()
const mockAddLog = vi.fn()

vi.mock('../use-task-sse', () => ({
  useTaskSSE: (opts: Record<string, unknown>) => {
    sseCallbacks = {
      onChatMessage: opts.onChatMessage as typeof sseCallbacks.onChatMessage,
      onToolActivity: opts.onToolActivity as typeof sseCallbacks.onToolActivity,
      onStatusChange: opts.onStatusChange as typeof sseCallbacks.onStatusChange,
      onComplete: opts.onComplete as typeof sseCallbacks.onComplete,
      onError: opts.onError as typeof sseCallbacks.onError,
      onErrorEvent: opts.onErrorEvent as typeof sseCallbacks.onErrorEvent,
      onOpen: opts.onOpen as typeof sseCallbacks.onOpen,
    }
    return {
      connectionStatus,
      logs: [],
      clearLogs: mockClearLogs,
      addLog: mockAddLog,
      reconnect: mockReconnect,
      disconnect: mockDisconnect,
    }
  },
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

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

describe('useTaskChat', () => {
  let queryClient: QueryClient

  beforeEach(() => {
    queryClient = createTestQueryClient()
    idCounter = 0
    connectionStatus = 'connected'
    vi.clearAllMocks()
  })

  it('adds message entry on onChatMessage callback', () => {
    const wrapper = createWrapper(queryClient)
    const { result } = renderHook(
      () => useTaskChat({ taskId: 'task-1', enabled: true }),
      { wrapper },
    )

    const chatEvent: ChatMessageEvent = {
      id: 'msg-1',
      role: 'assistant',
      content: 'Hello from agent',
      timestamp: '2026-01-01T00:00:00Z',
    }

    act(() => {
      sseCallbacks.onChatMessage?.(chatEvent)
    })

    expect(result.current.entries).toHaveLength(1)
    expect(result.current.entries[0]).toEqual({ type: 'message', data: chatEvent })
  })

  it('adds tool entry on onToolActivity callback', () => {
    const wrapper = createWrapper(queryClient)
    const { result } = renderHook(
      () => useTaskChat({ taskId: 'task-1', enabled: true }),
      { wrapper },
    )

    const toolEvent: ToolActivityEvent = {
      id: 'tool-1',
      name: 'read_file',
      summary: 'Reading main.ts',
      status: 'running',
      timestamp: '2026-01-01T00:00:00Z',
    }

    act(() => {
      sseCallbacks.onToolActivity?.(toolEvent)
    })

    expect(result.current.entries).toHaveLength(1)
    expect(result.current.entries[0]).toEqual({ type: 'tool', data: toolEvent })
  })

  it('merges tool_result with existing tool_use by matching id', () => {
    const wrapper = createWrapper(queryClient)
    const { result } = renderHook(
      () => useTaskChat({ taskId: 'task-1', enabled: true }),
      { wrapper },
    )

    const toolUse: ToolActivityEvent = {
      id: 'tool-merge-1',
      name: 'write_file',
      summary: 'Writing output.ts',
      status: 'running',
      timestamp: '2026-01-01T00:00:00Z',
    }

    const toolResult: ToolActivityEvent = {
      id: 'tool-merge-1',
      name: '', // tool_result events come with empty name
      summary: 'done',
      status: 'completed',
      timestamp: '2026-01-01T00:00:01Z',
    }

    act(() => {
      sseCallbacks.onToolActivity?.(toolUse)
    })
    expect(result.current.entries).toHaveLength(1)

    act(() => {
      sseCallbacks.onToolActivity?.(toolResult)
    })

    // Should still be 1 entry (merged, not added)
    expect(result.current.entries).toHaveLength(1)
    const mergedData = result.current.entries[0].data as ToolActivityEvent
    expect(mergedData.status).toBe('completed')
    // Name is preserved from the original tool_use event
    expect(mergedData.name).toBe('write_file')
    // Summary is preserved from original (not overwritten unless error)
    expect(mergedData.summary).toBe('Writing output.ts')
  })

  it('does not merge tool events when id is empty string', () => {
    const wrapper = createWrapper(queryClient)
    const { result } = renderHook(
      () => useTaskChat({ taskId: 'task-1', enabled: true }),
      { wrapper },
    )

    const toolEvent1: ToolActivityEvent = {
      id: '',
      name: 'tool_a',
      summary: 'First',
      status: 'running',
      timestamp: '2026-01-01T00:00:00Z',
    }

    const toolEvent2: ToolActivityEvent = {
      id: '',
      name: 'tool_b',
      summary: 'Second',
      status: 'completed',
      timestamp: '2026-01-01T00:00:01Z',
    }

    act(() => {
      sseCallbacks.onToolActivity?.(toolEvent1)
      sseCallbacks.onToolActivity?.(toolEvent2)
    })

    // Both should be added as separate entries
    expect(result.current.entries).toHaveLength(2)
  })

  it('addUserMessage adds entry with type message and role user', () => {
    const wrapper = createWrapper(queryClient)
    const { result } = renderHook(
      () => useTaskChat({ taskId: 'task-1', enabled: true }),
      { wrapper },
    )

    act(() => {
      result.current.addUserMessage('Hello from user')
    })

    expect(result.current.entries).toHaveLength(1)
    const entry = result.current.entries[0]
    expect(entry.type).toBe('message')
    const msgData = entry.data as ChatMessageEvent
    expect(msgData.role).toBe('user')
    expect(msgData.content).toBe('Hello from user')
    expect(msgData.id).toBeDefined()
    expect(msgData.timestamp).toBeDefined()
  })

  it('isConnected reflects SSE connection status', () => {
    const wrapper = createWrapper(queryClient)
    const { result } = renderHook(
      () => useTaskChat({ taskId: 'task-1', enabled: true }),
      { wrapper },
    )

    // The mocked useTaskSSE returns 'connected' by default
    expect(result.current.isConnected).toBe(true)
    expect(result.current.status).toBe('connected')
  })

  it('clearEntries empties the entries array', () => {
    const wrapper = createWrapper(queryClient)
    const { result } = renderHook(
      () => useTaskChat({ taskId: 'task-1', enabled: true }),
      { wrapper },
    )

    // Add some entries first
    act(() => {
      sseCallbacks.onChatMessage?.({
        id: 'msg-clear-1',
        role: 'assistant',
        content: 'Hello',
        timestamp: '2026-01-01T00:00:00Z',
      })
    })
    expect(result.current.entries).toHaveLength(1)

    act(() => {
      result.current.clearEntries()
    })

    expect(result.current.entries).toHaveLength(0)
  })

  it.each([
    // The server ends the stream of a task that was finished when it was opened
    ['reconnects when a finished task runs again and its stream had ended', 'disconnected', 1],
    ['does not reconnect when that stream is still open', 'connected', 0],
  ])('%s, and keeps the entries', (_, status, reconnections) => {
    connectionStatus = status
    const wrapper = createWrapper(queryClient)
    const { result, rerender } = renderHook(
      (props: { taskStatus: string }) =>
        useTaskChat({
          taskId: 'task-1',
          enabled: true,
          taskStatus: props.taskStatus,
        }),
      { wrapper, initialProps: { taskStatus: 'failed' } },
    )

    // Add an entry
    act(() => {
      sseCallbacks.onChatMessage?.({
        id: 'msg-transition-1',
        role: 'assistant',
        content: 'Previous conversation',
        timestamp: '2026-01-01T00:00:00Z',
      })
    })
    expect(result.current.entries).toHaveLength(1)

    // Transition from terminal (failed) to active (coding)
    rerender({ taskStatus: 'coding' })

    expect(result.current.entries).toHaveLength(1)
    expect(mockReconnect).toHaveBeenCalledTimes(reconnections)
    rerender({ taskStatus: 'awaiting_review' })
    expect(mockReconnect).toHaveBeenCalledTimes(reconnections)
  })

  let clock = 0
  /** When the server emits an event. A replay brings the same text. */
  const now = () => `2026-01-01T00:00:00.${String(++clock).padStart(9, '0')}+00:00`
  const message = (id: string, role: ChatMessageEvent['role'], content: string): ChatMessageEvent =>
    ({ id, role, content, timestamp: now() })
  const tool = (id: string, status: ToolActivityEvent['status'], summary: string, name = 'Bash'): ToolActivityEvent =>
    ({ id, name, summary, status, timestamp: now() })

  function renderChat() {
    const { result } = renderHook(() => useTaskChat({ taskId: 'task-1', enabled: true }), {
      wrapper: createWrapper(queryClient),
    })
    return {
      /** Returns what takes the message back. */
      send: (text: string) => {
        let takeBack = () => {}
        act(() => { takeBack = result.current.addUserMessage(text) })
        return () => act(() => takeBack())
      },
      receive: (...events: (ChatMessageEvent | ToolActivityEvent)[]) =>
        act(() => events.forEach((e) => ('role' in e ? sseCallbacks.onChatMessage?.(e) : sseCallbacks.onToolActivity?.(e)))),
      shown: () =>
        result.current.entries.map((entry) => {
          const data = entry.data as ChatMessageEvent | ToolActivityEvent
          return 'role' in data ? data.content : `${data.summary}: ${data.status}`
        }),
    }
  }

  // Codex numbers its items from `item_0` again on each run
  describe('when a run uses the tool ids of the last one', () => {
    const firstRun = () => [
      tool('item_0', 'running', 'ls'), tool('item_0', 'completed', 'ls'),
      tool('item_1', 'running', 'cat a.ts'), tool('item_1', 'error', 'cat a.ts'),
    ]

    it('shows its commands apart, and a replay changes nothing', () => {
      const chat = renderChat()
      const history = [...firstRun(), tool('item_0', 'running', 'npm test'), tool('item_0', 'error', 'npm test'), tool('item_1', 'running', 'ls')]
      const shown = ['ls: completed', 'cat a.ts: error', 'npm test: error', 'ls: running']
      chat.receive(...history)
      expect(chat.shown()).toEqual(shown)
      chat.receive(...history)
      expect(chat.shown()).toEqual(shown)

      chat.receive(tool('item_1', 'completed', 'ls'))
      expect(chat.shown()).toEqual([...shown.slice(0, 3), 'ls: completed'])
    })

    it('adds from a replay what was missed, each to its own run', () => {
      const chat = renderChat()
      const history = firstRun()
      chat.receive(...history.slice(0, 3))
      expect(chat.shown()).toEqual(['ls: completed', 'cat a.ts: running'])
      chat.receive(...history, tool('item_0', 'running', 'npm test'), tool('item_0', 'completed', 'npm test'), tool('item_1', 'running', 'npm run lint'))
      expect(chat.shown()).toEqual(['ls: completed', 'cat a.ts: error', 'npm test: completed', 'npm run lint: running'])
    })

    // The canceled run leaves its last command running for ever
    it.each<[string, () => (ChatMessageEvent | ToolActivityEvent)[], string[]]>([
      ['runs another command', () => [tool('item_0', 'running', 'ls')], ['ls: running']],
      ['says something and runs the same', () => [message('a', 'assistant', 'Again'), tool('item_0', 'running', 'npm test')], ['Again', 'npm test: running']],
    ])('shows its command after a run canceled in the middle of one: %s', (_, nextRun, expected) => {
      const chat = renderChat()
      chat.receive(tool('item_0', 'running', 'npm test'), ...nextRun())
      expect(chat.shown()).toEqual(['npm test: running', ...expected])
    })
  })

  // Antigravity reports a step as active on each of its updates
  it('shows one tool call that says twice that it is running once', () => {
    const chat = renderChat()
    chat.receive(tool('c1:3', 'running', ''), tool('c1:4', 'running', 'a.ts'), tool('c1:3', 'running', 'b.ts'), tool('c1:4', 'running', 'a.ts'))
    expect(chat.shown()).toEqual([': running', 'a.ts: running'])
    chat.receive(tool('c1:3', 'completed', 'b.ts'), tool('c1:4', 'completed', 'a.ts'))
    expect(chat.shown()).toEqual([': completed', 'a.ts: completed'])
  })

  describe('a message that the server refused', () => {
    it('goes away, and no other with the same text does', () => {
      const chat = renderChat()
      chat.send('Go on')
      chat.receive(message('a', 'assistant', 'Done'))
      const takeBack = chat.send('Go on')
      expect(chat.shown()).toEqual(['Go on', 'Done', 'Go on'])
      takeBack()
      expect(chat.shown()).toEqual(['Go on', 'Done'])
    })

    it('stays when a replay brought it: the server has it', () => {
      const chat = renderChat()
      const takeBack = chat.send('Go on')
      chat.receive(message('u1', 'user', 'Go on'))
      takeBack()
      expect(chat.shown()).toEqual(['Go on'])
    })
  })

  describe('when a new connection replays the history', () => {
    it('shows each entry once, and adds what was missed', () => {
      const chat = renderChat()
      const history = [message('a', 'assistant', 'Hi'), tool('t1', 'running', 'Reading main.ts'), tool('t1', 'completed', 'done', '')]
      chat.receive(...history)
      chat.receive(...history, message('b', 'assistant', 'Hi'))
      expect(chat.shown()).toEqual(['Hi', 'Reading main.ts: completed', 'Hi'])
    })

    it('shows the message just sent once, in its place, whether or not the server had stored it', () => {
      const chat = renderChat()
      const done = message('a', 'assistant', 'Done')
      chat.receive(done)
      chat.send('Rename it')
      chat.receive(done)
      expect(chat.shown()).toEqual(['Done', 'Rename it'])

      const stored = [done, message('u1', 'user', 'Rename it'), message('b', 'assistant', 'Renamed')]
      chat.receive(...stored)
      chat.receive(...stored)
      expect(chat.shown()).toEqual(['Done', 'Rename it', 'Renamed'])
    })

    it('keeps two messages with the same text apart', () => {
      const chat = renderChat()
      const done = message('a', 'assistant', 'Done')
      chat.send('Go on')
      chat.receive(done)
      chat.send('Go on')
      chat.receive(message('u1', 'user', 'Go on'), done, message('u2', 'user', 'Go on'))
      expect(chat.shown()).toEqual(['Go on', 'Done', 'Go on'])
    })
  })

  // The server clears the task's error when it runs again: the chat keeps where each run stopped
  describe('where a run stopped', () => {
    const CANCELED = 'Task canceled by user'

    function renderStops() {
      const { result } = renderHook(() => useTaskChat({ taskId: 'task-1', enabled: true }), {
        wrapper: createWrapper(queryClient),
      })
      return {
        status: (name: string) => act(() => sseCallbacks.onStatusChange?.(name)),
        error: (message: string, canceled = false) => act(() => sseCallbacks.onErrorEvent?.({ message, canceled })),
        /** An earlier run's stop, from the history a new connection replays. */
        replayed: (message: string, status?: string, canceled = false) =>
          act(() => sseCallbacks.onErrorEvent?.({ message, canceled, replayed: true, status })),
        /** A new connection: it replays the history. */
        open: () => act(() => sseCallbacks.onOpen?.()),
        say: (id: string, content: string) =>
          act(() => sseCallbacks.onChatMessage?.({ id, role: 'assistant', content, timestamp: `t-${id}` })),
        run: (...events: ToolActivityEvent[]) => act(() => events.forEach((e) => sseCallbacks.onToolActivity?.(e))),
        shown: () =>
          result.current.entries.map((entry) => {
            if (entry.type === 'stop') {
              const stop = entry.data as RunStop
              return `[${stop.canceled ? 'canceled' : 'stopped'}${stop.status ? ` ${stop.status}` : ''}: ${stop.message}]`
            }
            const data = entry.data as ChatMessageEvent | ToolActivityEvent
            return 'role' in data ? data.content : `${data.summary}: ${data.status}`
          }),
      }
    }

    it('keeps the stop in its place, with what the task became', () => {
      const chat = renderStops()
      chat.status('coding')
      chat.say('m1', 'Reading')
      chat.error(CANCELED, true)
      chat.status('canceled')
      chat.status('coding')
      chat.say('m2', 'Going on')
      expect(chat.shown()).toEqual(['Reading', `[canceled canceled: ${CANCELED}]`, 'Going on'])
    })

    it('takes the status the server sent first, as it does for conflicts', () => {
      const chat = renderStops()
      chat.status('coding')
      chat.status('merge_conflicts')
      chat.error('2 files conflict')
      expect(chat.shown()).toEqual(['[stopped merge_conflicts: 2 files conflict]'])
    })

    it('shows once the stop that a new connection to the finished task tells again', () => {
      const chat = renderStops()
      chat.open()
      chat.say('m1', 'Reading')
      chat.status('failed')
      chat.error('tests broke')
      // The replay
      chat.open()
      chat.say('m1', 'Reading')
      chat.status('failed')
      chat.error('tests broke')
      expect(chat.shown()).toEqual(['Reading', '[stopped failed: tests broke]'])
    })

    it('shows where each earlier run stopped, in its place, when a task is opened again', () => {
      const chat = renderStops()
      chat.open()
      chat.say('m1', 'First run')
      chat.replayed(CANCELED, 'canceled', true)
      chat.say('m2', 'Second run')
      chat.replayed('2 files conflict', 'merge_conflicts')
      chat.say('m3', 'Third run')
      // The end of a failed task's replay
      chat.status('failed')
      chat.error('tests broke')
      expect(chat.shown()).toEqual([
        'First run',
        `[canceled canceled: ${CANCELED}]`,
        'Second run',
        '[stopped merge_conflicts: 2 files conflict]',
        'Third run',
        '[stopped failed: tests broke]',
      ])
    })

    it('adds no stop already on screen when a new connection replays the history', () => {
      const chat = renderStops()
      chat.open()
      chat.status('coding')
      chat.say('m1', 'Reading')
      chat.error('tests broke')
      chat.status('failed')
      chat.status('coding')
      chat.say('m2', 'Retrying')
      chat.error('tests broke')
      chat.status('failed')
      // The server came back: the new connection replays both stops, then tells the last one
      chat.open()
      chat.say('m1', 'Reading')
      chat.replayed('tests broke', 'failed')
      chat.say('m2', 'Retrying')
      chat.status('failed')
      chat.error('tests broke')
      chat.status('coding')
      chat.say('m3', 'Third try')
      expect(chat.shown()).toEqual([
        'Reading',
        '[stopped failed: tests broke]',
        'Retrying',
        '[stopped failed: tests broke]',
        'Third try',
      ])
    })

    it('does not give a replayed stop the status of what came after it', () => {
      const chat = renderStops()
      chat.open()
      chat.replayed('tests broke')
      chat.status('canceled')
      chat.error(CANCELED, true)
      expect(chat.shown()).toEqual(['[stopped: tests broke]', `[canceled canceled: ${CANCELED}]`])
    })

    it('shows a new run that stops the same way', () => {
      const chat = renderStops()
      chat.status('failed')
      chat.error('tests broke')
      chat.status('planning')
      chat.status('failed')
      chat.error('tests broke')
      expect(chat.shown()).toEqual(['[stopped failed: tests broke]', '[stopped failed: tests broke]'])
    })

    it('ends the run of the command a cancel left running: the next run that reuses its id is apart', () => {
      const chat = renderStops()
      const call = (status: ToolActivityEvent['status'], summary: string): ToolActivityEvent =>
        ({ id: 'item_0', name: 'Bash', summary, status, timestamp: now() })
      chat.run(call('running', 'npm test'))
      chat.error(CANCELED, true)
      chat.status('canceled')
      chat.status('coding')
      chat.run(call('running', 'npm test'))
      expect(chat.shown()).toEqual(['npm test: running', `[canceled canceled: ${CANCELED}]`, 'npm test: running'])
    })
  })

  it('forwards onStatusChange callback to useTaskSSE', () => {
    const onStatusChange = vi.fn()
    const wrapper = createWrapper(queryClient)
    renderHook(
      () => useTaskChat({ taskId: 'task-1', enabled: true, onStatusChange }),
      { wrapper },
    )

    act(() => {
      sseCallbacks.onStatusChange?.('review')
    })

    expect(onStatusChange).toHaveBeenCalledWith('review')
  })

  it('forwards onComplete callback to useTaskSSE', () => {
    const onComplete = vi.fn()
    const wrapper = createWrapper(queryClient)
    renderHook(
      () => useTaskChat({ taskId: 'task-1', enabled: true, onComplete }),
      { wrapper },
    )

    act(() => {
      sseCallbacks.onComplete?.('https://github.com/pull/1')
    })

    expect(onComplete).toHaveBeenCalledWith('https://github.com/pull/1')
  })

  it('forwards onError callback to useTaskSSE', () => {
    const onError = vi.fn()
    const wrapper = createWrapper(queryClient)
    renderHook(
      () => useTaskChat({ taskId: 'task-1', enabled: true, onError }),
      { wrapper },
    )

    act(() => {
      sseCallbacks.onError?.('Something broke')
    })

    expect(onError).toHaveBeenCalledWith('Something broke')
  })
})
