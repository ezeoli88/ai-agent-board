import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import { delay, http, HttpResponse } from 'msw'
import { toast } from 'sonner'
import { Toaster } from '@/components/ui/sonner'
import { server } from '@/test/msw-server'
import { createMockChainTask, createMockSpec, createMockTask } from '@/test/fixtures'
import { reloadDrafts } from '@/test/reload-drafts'
import { act, fireEvent, renderWithProviders, screen, userEvent, waitFor, within } from '@/test/test-utils'
import { useDraftStore } from '@/stores/draft-store'
import { useTaskUIStore } from '../../stores/task-ui-store'
import type { Task } from '../../types'
import { TaskDrawer } from '../task-drawer'

// The whole drawer: real children, hooks and toasts. Only the server is fake: its HTTP answers
// (MSW), the task it stores (`db`) and the events it streams (`emit`).

vi.mock('@tanstack/react-router', () => ({
  useRouter: () => ({ navigate: vi.fn() }),
  Link: ({ children, to, ...props }: { children: React.ReactNode; to: string }) => (
    <a href={to} {...props}>{children}</a>
  ),
}))

interface FakeEventSource {
  readyState: number
  onerror: ((event: Event) => void) | null
  simulateMessage: (type: string, data: string) => void
  simulateError: () => void
}

const streams = () => (globalThis.EventSource as unknown as { instances: FakeEventSource[] }).instances
const openStreams = () => streams().filter((es) => es.readyState !== 2)

/** As a browser does: a closed stream delivers nothing, and an `error` message also fires `onerror`. */
function emit(type: string, data: unknown) {
  act(() => {
    for (const es of openStreams()) {
      es.simulateMessage(type, JSON.stringify(data))
      if (type === 'error') es.onerror?.(new MessageEvent('error', { data: JSON.stringify(data) }))
    }
  })
}

let db: Task

const prCard = (overrides: Partial<Task> = {}) =>
  createMockChainTask({ id: 't1', kind: 'spec_pr', status: 'awaiting_review', target_branch: 'main', ...overrides })

const conflicted = (overrides: Partial<Task> = {}) =>
  prCard({
    status: 'merge_conflicts',
    conflict_files: '["src/a.ts"]',
    error: 'The merge of main into the spec branch is in progress in your checkout.',
    ...overrides,
  })

const onPost = (action: string, answer: () => Promise<Response> | Response) =>
  server.use(http.post(`*/api/tasks/t1/${action}`, answer))

const toasts = () => [...document.querySelectorAll<HTMLElement>('[data-sonner-toast]')].map((t) => t.textContent ?? '')

const renderDrawer = () =>
  renderWithProviders(
    <>
      <TaskDrawer />
      <Toaster position="bottom-right" richColors closeButton />
    </>,
  )

/** Long enough for a second toast, or a second request, to have shown up. */
const settle = () => act(() => delay(80))

beforeEach(() => {
  Element.prototype.scrollIntoView = vi.fn()
  Element.prototype.setPointerCapture = vi.fn() // sonner, on a click; jsdom has none
  window.matchMedia = vi.fn().mockReturnValue({
    matches: false,
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
  })
  server.use(
    http.get('*/api/tasks/t1', () => HttpResponse.json(db)),
    http.get('*/api/specs', () => HttpResponse.json([createMockSpec({ id: 'spec-1', branch_name: 'spec/login' })])),
  )
  useTaskUIStore.getState().openDrawer('t1')
})

afterEach(() => {
  act(() => void toast.dismiss())
})

describe('Conflicts resolved, and creating the PR fails after the merge', () => {
  const reason =
    'Your merge is committed (abc1234), but the PR was not created. Click Create PR to try again. Reason: push failed'

  it('says it once, keeps the reason on the card and the stream open', async () => {
    db = conflicted()
    const seen: string[] = []
    const see = async (text: string) => seen.push((await screen.findByText(text)).textContent ?? '')
    onPost('resolve-conflicts', async () => {
      db = { ...db, status: 'approved', error: null }
      emit('status', { status: 'approved' })
      await see('Working on the merge...')
      db = { ...db, conflict_files: null }
      emit('status', { status: 'approved' })
      await see('Creating the pull request...')
      db = { ...db, status: 'awaiting_review', error: reason }
      emit('log', { timestamp: new Date().toISOString(), level: 'warn', message: reason })
      emit('status', { status: 'awaiting_review' })
      return HttpResponse.json({ error: 'Conflict', message: reason }, { status: 409 })
    })
    onPost('feedback', () => {
      db = { ...db, status: 'coding', error: null }
      emit('status', { status: 'coding' })
      return HttpResponse.json({ status: 'agent_resumed' })
    })
    const user = userEvent.setup()
    renderDrawer()
    await user.click(await screen.findByRole('button', { name: 'Conflicts resolved' }))

    expect(await screen.findByRole('button', { name: 'Create PR' })).toBeInTheDocument()
    expect(seen).toEqual(['Working on the merge...', 'Creating the pull request...'])
    await waitFor(() => expect(toasts()).toHaveLength(1))
    await settle()
    expect(toasts()).toEqual([reason])
    const failure = within(screen.getByRole('dialog')).getByRole('region', { name: 'Last action did not finish' })
    expect(failure).toHaveTextContent(reason)

    // The stream still works, and the next action takes the reason away
    await user.type(screen.getByPlaceholderText('Ask for changes on the whole branch…'), 'fix it{Enter}')
    await waitFor(() => expect(screen.queryByRole('region', { name: 'Last action did not finish' })).not.toBeInTheDocument())
    expect(openStreams()).toHaveLength(1)
    emit('chat_message', { id: 'm1', role: 'assistant', content: 'On it', timestamp: new Date().toISOString() })
    expect(await screen.findByText('On it')).toBeInTheDocument()
  })

  it('shows why the merge could not be committed, only in the conflicts section', async () => {
    const hook = 'The merge could not be committed. Reason: lint failed\nsrc/a.ts:1 error'
    db = conflicted({ error: hook })
    renderDrawer()
    const section = await screen.findByRole('region', { name: 'Conflicts with main' })
    expect(section).toHaveTextContent('src/a.ts:1 error')
    expect(screen.getAllByText(/The merge could not be committed/)).toHaveLength(1)
  })
})

describe('Create PR', () => {
  const pr_url = 'https://github.com/o/r/pull/1'

  it('says the PR was created once, with its url and every warning', async () => {
    db = prCard()
    const warning = 'The check for conflicts with main was skipped. Reason: no network'
    onPost('approve', () => {
      db = { ...db, status: 'pr_created', pr_url }
      emit('complete', { pr_url, summary: 'PR #1 created.' })
      emit('status', { status: 'pr_created' })
      return HttpResponse.json({ status: 'approved', pr_url, warnings: [warning] })
    })
    const user = userEvent.setup()
    renderDrawer()
    await user.click(await screen.findByRole('button', { name: 'Create PR' }))
    expect(await screen.findByRole('link', { name: 'View PR' })).toBeInTheDocument()
    await waitFor(() => expect(toasts()).toHaveLength(2))
    await settle()
    expect(toasts().sort()).toEqual([`Pull request created${pr_url}`, warning])
  })
})

describe('Resolve in VS Code', () => {
  it('keeps the conflicts on screen while the server starts the merge', async () => {
    db = conflicted()
    let finish = () => {}
    onPost('start-merge', async () => {
      db = { ...db, status: 'approved', error: null }
      emit('status', { status: 'approved' })
      await new Promise<void>((resolve) => { finish = resolve })
      db = conflicted()
      emit('status', { status: 'merge_conflicts' })
      return HttpResponse.json({ opened: true, path: 'C:\\r', conflict_files: ['src/a.ts'] })
    })
    const user = userEvent.setup()
    renderDrawer()
    await user.click(await screen.findByRole('button', { name: 'Resolve in VS Code' }))
    const section = screen.getByRole('region', { name: 'Conflicts with main' })

    expect(await screen.findByText('Working on the merge...')).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: /VS Code/ })).not.toBeInTheDocument()
    expect(section).toBeInTheDocument()
    act(() => finish())
    expect(await screen.findByRole('button', { name: 'Resolve in VS Code' })).toBeInTheDocument()
    // The same element all along: it was never taken away
    expect(section).toBeInTheDocument()
  })

  it('shows one toast when the merge started but VS Code did not open', async () => {
    db = conflicted()
    const warning = 'VS Code did not open: `code` was not found. Open C:\\work\\repo yourself.'
    onPost('start-merge', () =>
      HttpResponse.json({ opened: false, path: 'C:\\work\\repo', conflict_files: ['src/a.ts'], warnings: [warning] }),
    )
    const user = userEvent.setup()
    renderDrawer()
    await user.click(await screen.findByRole('button', { name: 'Resolve in VS Code' }))
    await waitFor(() => expect(toasts()).toHaveLength(1))
    await settle()
    expect(toasts()).toEqual([warning])
  })

})

describe('Closing the drawer and opening it again while an action runs', () => {
  it.each([
    ['Resolve in VS Code', 'start-merge', 'Starting the merge...', conflicted()],
    ['Conflicts resolved', 'resolve-conflicts', 'Finishing the merge...', conflicted()],
    ['Create PR', 'approve', 'Creating PR...', prCard()],
  ])('%s stays blocked', async (name, action, pending, card) => {
    db = card
    let requests = 0
    let finish = () => {}
    onPost(action, async () => {
      requests++
      await new Promise<void>((resolve) => { finish = resolve })
      return HttpResponse.json({ status: 'approved', opened: true, path: 'C:\\r', conflict_files: [] })
    })
    const user = userEvent.setup()
    renderDrawer()
    await user.click(await screen.findByRole('button', { name }))
    await screen.findByRole('button', { name: pending })
    act(() => useTaskUIStore.getState().closeDrawer())
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())

    act(() => useTaskUIStore.getState().openDrawer('t1'))
    expect(await screen.findByRole('button', { name: pending })).toBeDisabled()
    for (const other of screen.queryAllByRole('button', { name: /VS Code|Conflicts resolved|Back to review/ })) {
      expect(other).toBeDisabled()
    }
    act(() => finish())
    await waitFor(() => expect(screen.getByRole('button', { name })).toBeEnabled())
    expect(requests).toBe(1)
  })
})

describe('A message that was not sent', () => {
  const box = () => screen.findByPlaceholderText('Ask for changes on the whole branch…')
  const closeDrawer = async () => {
    act(() => useTaskUIStore.getState().closeDrawer())
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())
  }
  const openDrawer = (id: string) => act(() => useTaskUIStore.getState().openDrawer(id))

  it('is there when the drawer opens again, also after a reload, and not in another card', async () => {
    db = prCard()
    server.use(http.get('*/api/tasks/t2', () => HttpResponse.json({ ...db, id: 't2' })))
    const user = userEvent.setup()
    renderDrawer()
    await user.type(await box(), 'Rename it')

    await closeDrawer()
    openDrawer('t2')
    expect(await box()).toHaveValue('')
    await closeDrawer()
    await reloadDrafts()
    openDrawer('t1')
    expect(await box()).toHaveValue('Rename it')
  })

  it('is back in the box when the agent that could not take it ends', async () => {
    db = prCard()
    const user = userEvent.setup()
    renderDrawer()
    await user.type(await box(), 'Rename it')

    db = { ...db, status: 'coding' }
    emit('status', { status: 'coding' })
    expect(await screen.findByText(/^The agent can't take messages while it works/)).toBeInTheDocument()
    expect(screen.queryByRole('textbox')).not.toBeInTheDocument()

    db = { ...db, status: 'awaiting_review' }
    emit('status', { status: 'awaiting_review' })
    expect(await box()).toHaveValue('Rename it')
  })

  it.each([
    ['refuses it', 409],
    ['fails', 500],
  ])('stays only in the box when the server %s, and shows once when it is sent again', async (_, status) => {
    db = prCard()
    let requests = 0
    let refuse = () => {}
    onPost('feedback', async () => {
      requests++
      await new Promise<void>((resolve) => { refuse = resolve })
      return HttpResponse.json({ error: 'Conflict', message: 'Busy' }, { status })
    })
    const inChat = () => screen.queryAllByText('Rename it', { ignore: 'textarea' })
    const user = userEvent.setup()
    renderDrawer()
    await user.type(await box(), 'Rename it{Enter}')
    expect(inChat()).toHaveLength(1) // At once, before the server answers
    await waitFor(() => expect(requests).toBe(1))
    refuse()

    await waitFor(() => expect(toasts()).toEqual(['Failed to send feedback: Busy']))
    expect(inChat()).toHaveLength(0)
    expect(await box()).toHaveValue('Rename it')
    expect(await box()).toBeEnabled()
    await settle()
    expect(toasts()).toHaveLength(1)

    onPost('feedback', () => HttpResponse.json({ status: 'agent_resumed' }))
    await user.type(await box(), '{Enter}')
    await waitFor(async () => expect(await box()).toHaveValue(''))
    expect(inChat()).toHaveLength(1)
  })

  it('waits for the server, also when the drawer is closed meanwhile, and then goes away', async () => {
    db = prCard()
    let requests = 0
    let finish = () => {}
    onPost('feedback', async () => {
      requests++
      await new Promise<void>((resolve) => { finish = resolve })
      return HttpResponse.json({ status: 'changes_requested' })
    })
    const user = userEvent.setup()
    renderDrawer()
    await user.type(await box(), 'Rename it{Enter}')
    await waitFor(() => expect(requests).toBe(1))
    expect(await box()).toHaveValue('Rename it')
    await closeDrawer()

    openDrawer('t1')
    expect(await box()).toHaveValue('Rename it')
    expect(await box()).toBeDisabled()
    // It blocks the box, not the card's actions
    expect(screen.getByRole('button', { name: 'Create PR' })).toBeEnabled()
    await closeDrawer()

    finish()
    await waitFor(() => expect(toasts()).toEqual(['Feedback sent to agent']))
    openDrawer('t1')
    expect(await box()).toHaveValue('')
    expect(await box()).toBeEnabled()
  })

  it('is sent once when Enter is pressed again before the box locks', async () => {
    db = prCard()
    let requests = 0
    onPost('feedback', () => {
      requests++
      return HttpResponse.json({ status: 'changes_requested' })
    })
    const user = userEvent.setup()
    renderDrawer()
    const input = await box()
    await user.type(input, 'Rename it')
    fireEvent.keyDown(input, { key: 'Enter' })
    fireEvent.keyDown(input, { key: 'Enter' })

    await waitFor(() => expect(input).toHaveValue(''))
    await settle()
    expect(requests).toBe(1)
  })

  it('is deleted with its task', async () => {
    db = createMockTask({ id: 't1', status: 'canceled' })
    useDraftStore.getState().setText('task-chat:t1', 'Try again')
    useDraftStore.getState().setText('task-chat:t2', 'Rename it')
    server.use(
      http.delete('*/api/tasks/t1', () => new HttpResponse(null, { status: 204 })),
      http.get('*/api/setup/agents', () => HttpResponse.json({ agents: [] })),
      http.get('*/api/setup/settings', () => HttpResponse.json({ default_agent_type: null })),
    )
    const user = userEvent.setup()
    renderDrawer()
    await user.click(await screen.findByRole('button', { name: /^Delete/ }))
    await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: /^Delete/ }))
    await waitFor(() => expect(useDraftStore.getState().texts).toEqual({ 'task-chat:t2': 'Rename it' }))
  })
})

describe('Mark as Done', () => {
  it('stays blocked when the drawer is closed and opened again, and then the card is done', async () => {
    db = prCard()
    let finish = () => {}
    onPost('mark-done', async () => {
      await new Promise<void>((resolve) => { finish = resolve })
      db = { ...db, status: 'done' }
      return HttpResponse.json({ status: 'done', message: 'Marked as done.' })
    })
    const user = userEvent.setup()
    renderDrawer()
    await user.click(await screen.findByRole('button', { name: 'Mark as Done' }))
    await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Mark as Done' }))
    await screen.findByRole('button', { name: 'Marking as done...' })
    act(() => useTaskUIStore.getState().closeDrawer())
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())

    act(() => useTaskUIStore.getState().openDrawer('t1'))
    expect(await screen.findByRole('button', { name: 'Marking as done...' })).toBeDisabled()
    expect(screen.getByRole('button', { name: 'Create PR' })).toBeDisabled()
    act(() => finish())
    await waitFor(() => expect(screen.queryByRole('button', { name: 'Create PR' })).not.toBeInTheDocument())
    expect(screen.queryByRole('button', { name: /done/i })).not.toBeInTheDocument()
    await waitFor(() => expect(toasts()).toEqual(['Marked as done']))
  })
})

describe('Run checks again', () => {
  const passed = { result: 'done', tests: 'pass', notes: '', dirty_files: [] }

  it('goes from out of date to running to up to date, also when the drawer is closed meanwhile', async () => {
    db = prCard({ commit_sha: 'bbbbbbb2222', verification: { ...passed, commit_sha: 'aaaaaaa1111' } })
    let requests = 0
    let finish = () => {}
    onPost('verify', async () => {
      requests++
      await new Promise<void>((resolve) => { finish = resolve })
      db = { ...db, status: 'coding', verification: null }
      return HttpResponse.json({ status: 'verification_started', message: 'Checks started.' })
    })
    const user = userEvent.setup()
    renderDrawer()
    expect(await screen.findByText('Checks out of date')).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Run checks again' }))
    await screen.findByRole('button', { name: 'Starting the checks...' })
    act(() => useTaskUIStore.getState().closeDrawer())
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())

    act(() => useTaskUIStore.getState().openDrawer('t1'))
    expect(await screen.findByRole('button', { name: 'Starting the checks...' })).toBeDisabled()
    expect(screen.getByRole('button', { name: 'Create PR' })).toBeDisabled()
    act(() => finish())

    expect(await screen.findByText('Running the checks...')).toBeInTheDocument()
    expect(screen.queryByText('Checks out of date')).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: /checks|Create PR/i })).not.toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Cancel' })).toBeInTheDocument()

    db = { ...db, status: 'awaiting_review', verification: { ...passed, commit_sha: 'bbbbbbb2222' } }
    emit('status', { status: 'awaiting_review' })
    expect(await screen.findByText('Verification: done · Tests: pass')).toBeInTheDocument()
    expect(screen.queryByText('Running the checks...')).not.toBeInTheDocument()
    expect(requests).toBe(1)
    await waitFor(() => expect(toasts()).toEqual(['Checks started']))
  })
})

describe('A run that starts with the drawer open, after the last one ended', () => {
  const says = (id: string, content: string, role = 'assistant') =>
    ['chat_message', { id, role, content, timestamp: '2026-01-01T00:00:00Z' }] as const

  it('shows its output after a change request that failed, with what was there before', async () => {
    const stale: Task['verification'] = { result: 'done', tests: 'pass', notes: '', dirty_files: [], commit_sha: 'aaaaaaa1111' }
    db = prCard({ commit_sha: 'bbbbbbb2222', verification: stale })
    const run = () => {
      db = { ...db, status: 'coding', error: null }
      emit('status', { status: 'coding' })
      return HttpResponse.json({ status: 'started' })
    }
    const fail = (message: string) => {
      db = { ...db, status: 'awaiting_review', error: message }
      emit('error', { message })
      emit('status', { status: 'awaiting_review' })
    }
    onPost('feedback', run)
    onPost('verify', run)
    const user = userEvent.setup()
    renderDrawer()
    await user.type(await screen.findByPlaceholderText('Ask for changes on the whole branch…'), 'Rename it{Enter}')
    await waitFor(() => expect(toasts()).toEqual(['Feedback sent to agent']))
    emit(...says('m1', 'Renaming'))
    fail('tests broke')
    await waitFor(() => expect(toasts()).toContain('Task failedtests broke'))

    await user.click(await screen.findByRole('button', { name: 'Run checks again' }))
    await waitFor(() => expect(toasts()).toContain('Checks started'))
    emit(...says('m2', 'Running the tests'))
    expect(await screen.findByText('Running the tests')).toBeInTheDocument()
    expect(screen.getAllByText('Renaming')).toHaveLength(1)
    expect(screen.getAllByText('Rename it')).toHaveLength(1)
    expect(toasts().filter((text) => text.startsWith('Task failed'))).toEqual(['Task failedtests broke'])
    expect(streams()).toHaveLength(1)

    // Its own failure shows too, once even if the server sends it twice
    fail('no disk space')
    emit('error', { message: 'Not started: no disk space' })
    await waitFor(() => expect(toasts()).toContain('Task failedNot started: no disk space'))
    await settle()
    expect(toasts().filter((text) => text.startsWith('Task failed'))).toHaveLength(1)
  })

  it('shows the output of a retry of a task that was opened failed', async () => {
    db = createMockTask({ id: 't1', status: 'failed', error: 'tests broke' })
    server.use(
      http.get('*/api/setup/agents', () => HttpResponse.json({ agents: [] })),
      http.get('*/api/setup/settings', () => HttpResponse.json({ default_agent_type: null })),
    )
    onPost('execute', () => {
      db = { ...db, status: 'planning', error: null }
      return HttpResponse.json({ status: 'started' })
    })
    const user = userEvent.setup()
    renderDrawer()
    const retry = await screen.findByRole('button', { name: /^Retry/ })
    // The server replays the history of a finished task, and ends the stream
    emit(...says('m1', 'Fix the login', 'user'))
    emit(...says('m2', 'On it'))
    emit('status', { status: 'failed' })
    emit('error', { message: 'tests broke' })
    act(() => streams()[0].simulateError())
    expect(openStreams()).toHaveLength(0)

    await user.click(retry)
    await waitFor(() => expect(openStreams()).toHaveLength(1))
    emit(...says('m1', 'Fix the login', 'user'))
    emit(...says('m2', 'On it'))
    emit('status', { status: 'planning' })
    emit(...says('m3', 'Trying again'))
    expect(await screen.findByText('Trying again')).toBeInTheDocument()
    expect(screen.getAllByText('On it')).toHaveLength(1)
    expect(screen.getAllByText('Fix the login')).toHaveLength(1)
    expect(streams()).toHaveLength(2)
    expect(toasts().filter((text) => text.startsWith('Task failed'))).toHaveLength(1)
  })
})

describe('Toasts over the open drawer', () => {
  it('can be clicked without closing it; a click anywhere else outside still closes it', async () => {
    db = conflicted()
    const user = userEvent.setup()
    renderDrawer()
    await screen.findByRole('button', { name: 'Resolve in VS Code' })
    act(() => void toast.error('Read me', { duration: Infinity }))
    const message = await screen.findByText('Read me')

    // user-event refuses to click what `pointer-events: none` covers, as the modal drawer does to the page
    await user.click(message)
    expect(screen.getByRole('dialog')).toBeInTheDocument()
    await user.click(document.querySelector('[data-close-button]')!)
    await waitFor(() => expect(screen.queryByText('Read me')).not.toBeInTheDocument())
    expect(screen.getByRole('dialog')).toBeInTheDocument()

    await user.click(document.querySelector('[data-slot="sheet-overlay"]')!)
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())
  })
})

describe('Layout', () => {
  it('the spec details can be scrolled with the keyboard, and the drawer fits a narrow screen', async () => {
    db = conflicted()
    renderDrawer()
    const details = await screen.findByRole('region', { name: 'Spec details' })
    expect(details).toHaveAttribute('tabindex', '0')
    expect(details).toContainElement(screen.getByRole('region', { name: 'Conflicts with main' }))
    expect(screen.getByRole('dialog')).toHaveClass('max-w-full')
  })
})
