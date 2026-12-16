import { describe, expect, it } from 'vitest'
import { delay, http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import { createMockSpec, createMockTask } from '@/test/fixtures'
import { mockRepos, renderMainLayoutApp } from '@/test/main-layout-app'
import { createMockRepo } from '@/test/repo-fixture'
import { createTestQueryClient, screen, waitFor } from '@/test/test-utils'
import { repoKeys } from '@/features/repos/hooks/query-keys'
import { useRepoStore } from '@/features/repos/stores/repo-store'
import { useLayoutStore } from '@/stores/layout-store'

const repoA = createMockRepo({ id: 'repo-a', name: 'alpha' })
const repoB = createMockRepo({ id: 'repo-b', name: 'beta' })

const select = (id: string) => useRepoStore.getState().setSelectedRepoId(id)
const selectedId = () => useRepoStore.getState().selectedRepoId
const notFound = () => HttpResponse.json({ message: 'Not found' }, { status: 404 })

describe('MainLayout: the repo a page works with', () => {
  it('loads the stored repo and stays on the page', async () => {
    select('repo-b')
    mockRepos([repoA, repoB])
    const { router } = renderMainLayoutApp('/board')

    expect(await screen.findByText('Repo: beta')).toBeInTheDocument()
    expect(router.state.location.pathname).toBe('/board')
  })

  it('goes to /repos when no repo is stored', async () => {
    mockRepos([repoA])
    const { router } = renderMainLayoutApp('/board')

    expect(await screen.findByText('Repos page')).toBeInTheDocument()
    // The board is where a choice goes anyway.
    expect(router.state.location.search).toEqual({})
  })

  it('does not show a page without a repo, nor redirect, before the list has loaded', async () => {
    server.use(http.get('*/api/repos', () => delay('infinite')))
    const { visited } = renderMainLayoutApp('/specs')

    expect(await screen.findByRole('status')).toHaveTextContent('Loading')
    await delay(50)
    expect(visited).toEqual(['/specs'])
    expect(screen.queryByText('Specs page')).not.toBeInTheDocument()
  })

  it('drops a stored repo that is no longer in the list, and goes to /repos', async () => {
    select('gone')
    mockRepos([repoA])
    const { router } = renderMainLayoutApp('/specs')

    expect(await screen.findByText('Repos page')).toBeInTheDocument()
    expect(selectedId()).toBeNull()
    expect(sessionStorage.getItem('dash-agent-repo')).not.toContain('gone')
    expect(localStorage.getItem('dash-agent-repo')).toBeNull()
    // Choosing a repo there comes back here.
    expect(router.state.location.search).toEqual({ from: '/specs' })
  })

  it('keeps the stored repo when the list cannot be loaded', async () => {
    select('repo-a')
    server.use(
      http.get('*/api/repos', () => HttpResponse.json({ message: 'Down' }, { status: 502 })),
      http.get('*/api/repos/:id', () => HttpResponse.json({ message: 'Down' }, { status: 502 })),
    )
    const { queryClient, visited } = renderMainLayoutApp('/board')

    await waitFor(() => expect(queryClient.getQueryState(repoKeys.list())?.status).toBe('error'))
    expect(screen.getByText('Board page')).toBeInTheDocument()
    expect(selectedId()).toBe('repo-a')
    expect(visited).toEqual(['/board'])
  })

  // After adding a repo, the list from before is still in the cache.
  it('checks the stored repo against the fresh list, not the cached one', async () => {
    select('repo-b')
    mockRepos([repoA, repoB])
    const queryClient = createTestQueryClient()
    queryClient.setQueryData(repoKeys.list(), [repoA], { updatedAt: 1 })
    const { visited } = renderMainLayoutApp('/board', { queryClient })

    expect(await screen.findByText('Repo: beta')).toBeInTheDocument()
    expect(visited).toEqual(['/board'])
  })
})

describe('MainLayout: room for the sidebar', () => {
  it.each([
    ['expanded', false, 'lg:ml-[280px]'],
    ['collapsed', true, 'lg:ml-16'],
  ])('is left from lg only, when it is %s', async (_, isSidebarCollapsed, margin) => {
    useLayoutStore.setState({ isSidebarCollapsed })
    select('repo-a')
    mockRepos([repoA])
    renderMainLayoutApp('/board')

    const main = await screen.findByRole('main')
    expect(main.className.match(/\S*\bml-\S+/g)).toEqual([margin])
  })
})

describe.each([
  {
    page: 'a spec',
    path: '/specs/s1',
    endpoint: '*/api/specs/s1',
    title: 'My spec',
    missing: 'Spec not found',
    entity: (repository_id: string) => createMockSpec({ id: 's1', title: 'My spec', repository_id }),
  },
  {
    page: 'a diff',
    path: '/diff/t1',
    endpoint: '*/api/tasks/t1',
    title: 'My task',
    missing: 'Task not found',
    entity: (repository_id: string) => createMockTask({ id: 't1', title: 'My task', repository_id }),
  },
])('MainLayout: the link to $page decides the repo', ({ path, endpoint, title, missing, entity }) => {
  it.each([
    ['another repo is selected', 'repo-a'],
    ['none is selected', null],
  ])('when %s', async (_, stored) => {
    if (stored) select(stored)
    mockRepos([repoA, repoB])
    let requests = 0
    server.use(
      http.get(endpoint, () => {
        requests++
        return HttpResponse.json(entity('repo-b'))
      }),
    )
    // The app's: data that has just loaded is not asked for again.
    const queryClient = createTestQueryClient()
    queryClient.setDefaultOptions({ queries: { retry: false, staleTime: 60_000 } })
    const { visited } = renderMainLayoutApp(path, { queryClient })

    expect(await screen.findByText('Repo: beta')).toBeInTheDocument()
    expect(await screen.findByText(title)).toBeInTheDocument()
    expect(sessionStorage.getItem('dash-agent-repo')).toContain('repo-b')
    expect(localStorage.getItem('dash-agent-repo')).toContain('repo-b')
    expect(visited).toEqual([path])
    expect(requests).toBe(1)
  })

  it('but not when it does not exist: the page says so', async () => {
    select('repo-a')
    mockRepos([repoA])
    server.use(http.get(endpoint, notFound))
    const { visited } = renderMainLayoutApp(path)

    // useTask retries twice before it gives up.
    expect(await screen.findByText(missing, {}, { timeout: 4500 })).toBeInTheDocument()
    expect(screen.getByText('Repo: alpha')).toBeInTheDocument()
    expect(visited).toEqual([path])
  })

  it('but not when it does not exist and no repo is selected: to /repos', async () => {
    mockRepos([repoA])
    server.use(http.get(endpoint, notFound))
    const { router } = renderMainLayoutApp(path)

    expect(await screen.findByText('Repos page')).toBeInTheDocument()
    expect(router.state.location.search).toEqual({ from: path })
  })

  it('but not when its repo was deleted: the selected one stays', async () => {
    select('repo-a')
    mockRepos([repoA])
    server.use(http.get(endpoint, () => HttpResponse.json(entity('gone'))))
    const { visited } = renderMainLayoutApp(path)

    expect(await screen.findByText(title)).toBeInTheDocument()
    expect(await screen.findByText('Repo: alpha')).toBeInTheDocument()
    expect(visited).toEqual([path])
  })
})
