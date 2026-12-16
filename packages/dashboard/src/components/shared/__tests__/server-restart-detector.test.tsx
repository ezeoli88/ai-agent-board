import { describe, expect, it, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import { createMockSpec } from '@/test/fixtures'
import { mockRepos, renderMainLayoutApp } from '@/test/main-layout-app'
import { createMockRepo } from '@/test/repo-fixture'
import { act, screen, userEvent, waitFor } from '@/test/test-utils'
import { useRepoStore } from '@/features/repos/stores/repo-store'
import { ServerRestartDetector } from '../server-restart-detector'

const repoA = createMockRepo({ id: 'repo-a', name: 'alpha' })
const repoB = createMockRepo({ id: 'repo-b', name: 'beta' })

/** What `lib/api-client.ts` sends when a response comes from a new server process. */
const restart = () => act(() => window.dispatchEvent(new Event('server-restart')))

async function openSpec() {
  useRepoStore.getState().setSelectedRepoId('repo-a')
  mockRepos([repoA, repoB])
  server.use(
    http.get('*/api/specs/s1', () =>
      HttpResponse.json(createMockSpec({ id: 's1', title: 'Before', repository_id: 'repo-a' })),
    ),
  )
  const app = renderMainLayoutApp('/specs/s1', {
    extra: (
      <>
        <ServerRestartDetector />
        <input aria-label="Unsaved" />
      </>
    ),
  })
  expect(await screen.findByText('Before')).toBeInTheDocument()
  expect(await screen.findByText('Repo: alpha')).toBeInTheDocument()
  await userEvent.type(screen.getByRole('textbox', { name: 'Unsaved' }), 'half a sentence')
  return app
}

describe('ServerRestartDetector', () => {
  it('reloads the data and keeps the page, the repo and what the user was writing', async () => {
    const { visited } = await openSpec()
    const page = screen.getByRole('heading', { name: 'Spec page' })
    server.use(
      http.get('*/api/specs/s1', () =>
        HttpResponse.json(createMockSpec({ id: 's1', title: 'After', repository_id: 'repo-a' })),
      ),
    )

    restart()

    expect(await screen.findByText('After')).toBeInTheDocument()
    // The same element: the page was never taken down.
    expect(page).toBeInTheDocument()
    expect(screen.getByRole('textbox', { name: 'Unsaved' })).toHaveValue('half a sentence')
    expect(useRepoStore.getState().selectedRepoId).toBe('repo-a')
    expect(visited).toEqual(['/specs/s1'])
  })

  it('goes to /repos when the new server does not have the repo', async () => {
    const { router } = await openSpec()
    mockRepos([repoB])
    server.use(http.get('*/api/specs/s1', () => HttpResponse.json({ message: 'Not found' }, { status: 404 })))

    restart()

    expect(await screen.findByText('Repos page')).toBeInTheDocument()
    expect(useRepoStore.getState().selectedRepoId).toBeNull()
    expect(router.state.location.search).toEqual({ from: '/specs/s1' })
  })

  it('stays when the new server cannot answer yet', async () => {
    const { queryClient, visited } = await openSpec()
    server.use(
      http.get('*/api/repos', () => HttpResponse.json({ message: 'Starting' }, { status: 503 })),
      http.get('*/api/repos/:id', () => HttpResponse.json({ message: 'Starting' }, { status: 503 })),
    )

    restart()

    await waitFor(() => expect(queryClient.getQueryState(['repos', 'list'])?.status).toBe('error'))
    expect(screen.getByText('Repo: alpha')).toBeInTheDocument()
    expect(visited).toEqual(['/specs/s1'])
  })

  it('reloads once for a burst of events', async () => {
    const { queryClient } = await openSpec()
    const calls = mockRepos([repoA, repoB])

    restart()
    restart()
    restart()

    await waitFor(() => expect(calls.list).toBe(1))
    await waitFor(() => expect(queryClient.isFetching()).toBe(0))
    expect(calls.list).toBe(1)
  })

  // The real event, from `lib/api-client.ts`: the first answers of the new server arrive together.
  it('does not ask twice for what the new server is already answering', async () => {
    localStorage.setItem('agent-board-server-id', 'before-the-restart')
    const { queryClient } = await openSpec()
    const requests: string[] = []
    const answer = (body: object) => (info: { request: Request }) => {
      requests.push(new URL(info.request.url).pathname)
      return HttpResponse.json(body, { headers: { 'X-Server-ID': 'after-the-restart' } })
    }
    server.use(
      http.get('*/api/repos', answer([repoA])),
      http.get('*/api/repos/repo-a', answer(repoA)),
      http.get('*/api/specs/s1', answer(createMockSpec({ id: 's1', title: 'After', repository_id: 'repo-a' }))),
    )
    const onRestart = vi.fn()
    window.addEventListener('server-restart', onRestart)

    await act(() => queryClient.refetchQueries())
    await waitFor(() => expect(queryClient.isFetching()).toBe(0))
    window.removeEventListener('server-restart', onRestart)
    localStorage.removeItem('agent-board-server-id')

    expect(await screen.findByText('After')).toBeInTheDocument()
    expect(onRestart).toHaveBeenCalledTimes(1)
    expect(requests.sort()).toEqual(['/api/repos', '/api/repos/repo-a', '/api/specs/s1'])
  })
})
