import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import { delay, http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import { createMockTask } from '@/test/fixtures'
import { act, renderWithProviders, screen, userEvent, waitFor, within } from '@/test/test-utils'
import { useDataInvalidation } from '@/hooks/use-data-invalidation'
import { useTasks } from '../../hooks/use-tasks'
import { useTaskUIStore } from '../../stores/task-ui-store'
import type { Task } from '../../types'
import { TaskDrawer } from '../task-drawer'

// The board page with its drawer, the task list and the global /api/events stream. Only the
// server is fake: its HTTP answers (MSW), the task it stores (`db`) and the events it streams.

vi.mock('@tanstack/react-router', () => ({
  useRouter: () => ({ navigate: vi.fn() }),
  Link: ({ children, to, ...props }: { children: React.ReactNode; to: string }) => (
    <a href={to} {...props}>{children}</a>
  ),
}))

interface FakeEventSource {
  url: string
  readyState: number
  onerror: ((event: Event) => void) | null
  simulateOpen: () => void
  simulateMessage: (type: string, data: string) => void
  simulateError: () => void
}

const streams = () => (globalThis.EventSource as unknown as { instances: FakeEventSource[] }).instances
const taskStreams = () => streams().filter((es) => es.url.includes('/api/tasks/t1/logs'))
const openTaskStreams = () => taskStreams().filter((es) => es.readyState !== 2)
const lastTaskStream = () => taskStreams()[taskStreams().length - 1]

/** As a browser does: a stream opens before its first event, a closed one delivers nothing, and an `error` message also fires `onerror`. */
function emit(type: string, data: unknown) {
  act(() => {
    for (const es of openTaskStreams()) {
      if (es.readyState === 0) es.simulateOpen()
      es.simulateMessage(type, JSON.stringify(data))
      if (type === 'error') es.onerror?.(new MessageEvent('error', { data: JSON.stringify(data) }))
    }
  })
}

/** What the server sends on /api/events after it changed the task. */
function dataChanged() {
  act(() => {
    for (const es of streams().filter((s) => s.url.includes('/api/events'))) {
      es.simulateMessage('data-change', JSON.stringify({ entity: 'task', action: 'updated', id: 't1' }))
    }
  })
}

const says = (id: string, content: string, role = 'assistant') =>
  ['chat_message', { id, role, content, timestamp: `2026-01-01T00:00:0${id.slice(1)}Z` }] as const

const CANCELED = 'Task canceled by user'

let db: Task
const gets = { task: 0, list: 0 }

function Board() {
  const { data } = useTasks({ repository_id: 'repo-1' })
  return <p>{data ? `${data.length} tasks` : 'Loading the board'}</p>
}

function Events() {
  useDataInvalidation()
  return null
}

const renderPage = () =>
  renderWithProviders(
    <>
      <Events />
      <Board />
      <TaskDrawer />
    </>,
  )

/** The server's cancel: it stores the task as canceled, then tells each stream. */
function cancelOnServer() {
  server.use(
    http.post('*/api/tasks/t1/cancel', () => {
      db = { ...db, status: 'canceled', error: CANCELED }
      emit('error', { message: CANCELED })
      emit('status', { status: 'canceled' })
      dataChanged()
      return HttpResponse.json({ status: 'canceled' })
    }),
  )
}

async function cancelTask(user: ReturnType<typeof userEvent.setup>) {
  await user.click(await screen.findByRole('button', { name: 'Cancel' }))
  await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Cancel Task' }))
  // The banner of the current error
  expect(await screen.findByText(CANCELED)).toBeInTheDocument()
}

/** Long enough for any other refetch to have started. */
const settle = () => act(() => delay(200))

beforeEach(() => {
  Element.prototype.scrollIntoView = vi.fn()
  gets.task = 0
  gets.list = 0
  server.use(
    http.get('*/api/tasks/t1', () => {
      gets.task++
      return HttpResponse.json(db)
    }),
    // An empty board: it polls none, so each request counted is a refetch
    http.get('*/api/tasks', ({ request }) => {
      if (new URL(request.url).searchParams.get('repository_id') === 'repo-1') gets.list++
      return HttpResponse.json([])
    }),
    http.get('*/api/setup/agents', () => HttpResponse.json({ agents: [] })),
    http.get('*/api/setup/settings', () => HttpResponse.json({ default_agent_type: null })),
  )
  useTaskUIStore.getState().openDrawer('t1')
})

afterEach(() => {
  vi.useRealTimers()
})

describe('One change, one refetch', () => {
  it('canceling refetches the task and the board once, though the server tells it four ways', async () => {
    db = createMockTask({ id: 't1', status: 'planning' })
    cancelOnServer()
    const user = userEvent.setup()
    renderPage()
    await screen.findByRole('button', { name: 'Cancel' })
    await screen.findByText('0 tasks')
    emit(...says('m1', 'Reading the code'))
    await settle()
    const before = { ...gets }

    await cancelTask(user)
    await settle()

    expect(gets.task - before.task).toBe(1)
    expect(gets.list - before.list).toBe(1)
  })

  it('replaying the history of a task refetches it at most once', async () => {
    db = createMockTask({ id: 't1', status: 'planning' })
    renderPage()
    await screen.findByRole('button', { name: 'Cancel' })
    await settle()
    const before = { ...gets }

    emit('status', { status: 'planning' })
    emit('status', { status: 'coding' })
    emit('status', { status: 'planning' })
    await settle()

    expect(gets.task - before.task).toBe(1)
    expect(gets.list - before.list).toBe(1)
  })
})

describe('The chat history keeps where a run stopped', () => {
  it('after a message runs the canceled task again, in its place', async () => {
    db = createMockTask({ id: 't1', status: 'planning' })
    cancelOnServer()
    server.use(
      http.post('*/api/tasks/t1/feedback', () => {
        db = { ...db, status: 'planning', error: null }
        emit('status', { status: 'planning' })
        dataChanged()
        return HttpResponse.json({ status: 'agent_resumed' })
      }),
    )
    const user = userEvent.setup()
    renderPage()
    await screen.findByRole('button', { name: 'Cancel' })
    emit(...says('m1', 'Reading the code'))

    await cancelTask(user)
    expect(screen.getByRole('separator', { name: 'Task canceled' })).toBeInTheDocument()

    await user.type(await screen.findByPlaceholderText('Send a message to the agent...'), 'Go on{Enter}')
    // The banner was about the current error: it goes once the task runs again
    await waitFor(() => expect(screen.queryByText(CANCELED)).not.toBeInTheDocument())
    expect(await screen.findByRole('button', { name: 'Cancel' })).toBeInTheDocument()

    const marker = screen.getByRole('separator', { name: 'Task canceled' })
    const before = screen.getByText('Reading the code')
    const after = screen.getByText('Go on', { ignore: 'textarea' })
    expect(before.compareDocumentPosition(marker) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
    expect(marker.compareDocumentPosition(after) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
    expect(screen.getAllByRole('separator', { name: 'Task canceled' })).toHaveLength(1)
  })

  it('after a retry of a task that was opened failed, also when the stream starts again', async () => {
    db = createMockTask({ id: 't1', status: 'failed', error: 'tests broke' })
    server.use(
      http.post('*/api/tasks/t1/execute', () => {
        db = { ...db, status: 'planning', error: null }
        dataChanged()
        return HttpResponse.json({ status: 'started' })
      }),
    )
    const user = userEvent.setup()
    renderPage()
    const retry = await screen.findByRole('button', { name: /^Retry/ })
    // The server replays the history of a finished task, says why it stopped, and ends the stream
    emit(...says('m1', 'Reading the code'))
    emit('status', { status: 'failed' })
    emit('error', { message: 'tests broke' })
    act(() => taskStreams()[0].simulateError())
    expect(screen.getByRole('separator', { name: 'Task failed' })).toBeInTheDocument()

    await user.click(retry)
    await waitFor(() => expect(openTaskStreams()).toHaveLength(1))
    emit(...says('m1', 'Reading the code'))
    emit('status', { status: 'planning' })
    emit(...says('m2', 'Trying again'))

    expect(await screen.findByText('Trying again')).toBeInTheDocument()
    // Running again: the banner of the error went, the history keeps it
    expect(await screen.findByRole('button', { name: 'Cancel' })).toBeInTheDocument()
    expect(screen.getAllByText('tests broke')).toHaveLength(1)
    const markers = screen.getAllByRole('separator', { name: 'Task failed' })
    expect(markers).toHaveLength(1)
    expect(screen.getByText('Reading the code').compareDocumentPosition(markers[0]) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
    expect(markers[0].compareDocumentPosition(screen.getByText('Trying again')) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
  })
})

describe('When the server stops', () => {
  const LOST = 'Connection lost. Reconnecting…'
  const STOPPED = 'The server stopped while the agent was working. Retry to run it again.'

  it('says the connection is lost and holds the actions, until the stream is back', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true })
    db = createMockTask({ id: 't1', status: 'planning' })
    renderPage()
    await screen.findByRole('button', { name: 'Cancel' })
    emit(...says('m1', 'Reading the code'))
    expect(screen.queryByText(LOST)).not.toBeInTheDocument()

    act(() => lastTaskStream().simulateError())
    expect(await screen.findByText(LOST)).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Cancel' })).toBeDisabled()

    // The next try fails too: still lost
    act(() => void vi.advanceTimersByTime(3000))
    expect(taskStreams()).toHaveLength(2)
    act(() => lastTaskStream().simulateError())
    expect(screen.getByText(LOST)).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Cancel' })).toBeDisabled()

    // The server is back: it failed the cut run, and its stream says so
    db = { ...db, status: 'failed', error: STOPPED }
    act(() => void vi.advanceTimersByTime(3000))
    emit(...says('m1', 'Reading the code'))
    emit('status', { status: 'failed' })
    emit('error', { message: STOPPED })

    await waitFor(() => expect(screen.queryByText(LOST)).not.toBeInTheDocument())
    expect(await screen.findByRole('button', { name: /^Retry/ })).toBeEnabled()
    expect(screen.getAllByText(STOPPED).length).toBeGreaterThan(0)
  })
})
