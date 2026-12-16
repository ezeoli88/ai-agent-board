import { describe, it, expect, vi, beforeEach } from 'vitest'
import { http, HttpResponse } from 'msw'
import { toast } from 'sonner'
import { server } from '@/test/msw-server'
import { createMockTask } from '@/test/fixtures'
import { act, renderWithRouterProviders, screen, userEvent, waitFor } from '@/test/test-utils'
import { useTaskUIStore } from '@/features/tasks/stores/task-ui-store'
import { useEntityRepo } from '@/features/repos/hooks/use-entity-repo'
import { parseTaskParam } from '@/features/tasks/utils/drawer-search'
import BoardPage from '../page'

vi.mock('sonner', () => ({ toast: { success: vi.fn(), error: vi.fn(), info: vi.fn() } }))
vi.mock('@/features/board', () => ({ BoardView: () => <div>Board</div> }))

beforeEach(() => {
  vi.clearAllMocks()
  server.use(
    http.get('*/api/tasks/t1', () =>
      HttpResponse.json(createMockTask({ id: 't1', title: 'Linked task', status: 'draft', repository_id: 'repo-2' })),
    ),
    http.get('*/api/tasks/gone', () => HttpResponse.json({ error: 'Task not found' }, { status: 404 })),
    http.get('*/api/setup/agents', () => HttpResponse.json({ agents: [] })),
    http.get('*/api/setup/settings', () => HttpResponse.json({ default_agent_type: null })),
  )
})

function renderBoard(initialEntry: string) {
  return renderWithRouterProviders(<BoardPage />, { routePath: '/board', initialEntry })
}

const taskInUrl = (router: ReturnType<typeof renderBoard>['router']) =>
  (router.state.location.search as { task?: unknown }).task

describe('Task drawer in the URL (/board?task=<id>)', () => {
  it('opens the drawer of the task in the URL on load', async () => {
    renderBoard('/board?task=t1')

    expect(await screen.findByRole('dialog', { name: 'Linked task' })).toBeInTheDocument()
    expect(useTaskUIStore.getState().drawerTaskId).toBe('t1')
  })

  it('puts the task in the URL when a card opens its drawer, and Back closes it', async () => {
    const { router } = renderBoard('/board')
    await screen.findByText('Board')

    act(() => useTaskUIStore.getState().openDrawer('t1'))

    expect(await screen.findByRole('dialog', { name: 'Linked task' })).toBeInTheDocument()
    expect(taskInUrl(router)).toBe('t1')

    act(() => router.history.back())

    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())
    expect(useTaskUIStore.getState().drawerTaskId).toBeNull()
    expect(taskInUrl(router)).toBeUndefined()
  })

  it('takes the task out of the URL when the drawer closes, without a new history entry', async () => {
    const user = userEvent.setup()
    const { router } = renderBoard('/board?task=t1')
    await screen.findByRole('dialog', { name: 'Linked task' })
    const entries = router.history.length

    await user.keyboard('{Escape}')

    await waitFor(() => expect(taskInUrl(router)).toBeUndefined())
    expect(router.state.location.pathname).toBe('/board')
    expect(useTaskUIStore.getState().drawerTaskId).toBeNull()
    expect(router.history.length).toBe(entries)
  })

  describe('closing a drawer that a card opened', () => {
    const historyIndex = (router: ReturnType<typeof renderBoard>['router']) => router.history.location.state.__TSR_index

    async function openFromTheBoard() {
      const rendered = renderBoard('/board')
      await screen.findByText('Board')
      const boardIndex = historyIndex(rendered.router)
      act(() => useTaskUIStore.getState().openDrawer('t1'))
      await screen.findByRole('dialog', { name: 'Linked task' })
      expect(historyIndex(rendered.router)).toBe(boardIndex + 1)
      return { ...rendered, boardIndex }
    }

    it('goes Back to the board, so the next Back leaves it', async () => {
      const user = userEvent.setup()
      const { router, boardIndex } = await openFromTheBoard()

      await user.keyboard('{Escape}')

      await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())
      expect(taskInUrl(router)).toBeUndefined()
      expect(historyIndex(router)).toBe(boardIndex)
    })

    it('goes Back to the board also after the drawer moved to another task', async () => {
      server.use(
        http.get('*/api/tasks/t2', () =>
          HttpResponse.json(createMockTask({ id: 't2', title: 'Other task', status: 'draft' })),
        ),
      )
      const user = userEvent.setup()
      const { router, boardIndex } = await openFromTheBoard()
      act(() => useTaskUIStore.getState().openDrawer('t2'))
      await screen.findByRole('dialog', { name: 'Other task' })
      expect(historyIndex(router)).toBe(boardIndex + 1)

      await user.keyboard('{Escape}')

      await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())
      expect(historyIndex(router)).toBe(boardIndex)
    })
  })

  it('closes the drawer, drops the param and says so when the task does not exist', async () => {
    const { router } = renderBoard('/board?task=gone')

    await waitFor(() => expect(taskInUrl(router)).toBeUndefined())
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument()
    expect(useTaskUIStore.getState().drawerTaskId).toBeNull()
    expect(toast.error).toHaveBeenCalledTimes(1)
    expect(vi.mocked(toast.error).mock.calls[0][0]).toMatch(/not found|no longer exists/i)
  })
})

describe('parseTaskParam', () => {
  it('keeps a string id, also when the router parsed it as a number', () => {
    expect(parseTaskParam('t1')).toBe('t1')
    expect(parseTaskParam(12345)).toBe('12345')
  })

  it.each([undefined, null, '', '   ', {}, [], true])('ignores %j', (value) => {
    expect(parseTaskParam(value)).toBeUndefined()
  })
})

describe('Repository of the linked task', () => {
  function RepoProbe() {
    const { repoId } = useEntityRepo()
    return <p>repo:{repoId ?? 'none'}</p>
  }

  it('is the repository the board works with, so a link to a task of another repo opens', async () => {
    renderWithRouterProviders(<RepoProbe />, { routePath: '/board', initialEntry: '/board?task=t1' })

    expect(await screen.findByText('repo:repo-2')).toBeInTheDocument()
  })

  it('is none without a task in the URL', async () => {
    renderWithRouterProviders(<RepoProbe />, { routePath: '/board', initialEntry: '/board' })

    expect(await screen.findByText('repo:none')).toBeInTheDocument()
  })
})
