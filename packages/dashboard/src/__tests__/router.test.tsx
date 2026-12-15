import { describe, it, expect, vi, beforeEach } from 'vitest'
import { render, screen, waitFor, act } from '@testing-library/react'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import { useRepoStore } from '@/features/repos/stores/repo-store'

/**
 * Tests for router guards (beforeLoad) in router.tsx.
 *
 * Approach: We mock all page components and heavy dependencies to keep the
 * tests focused on route guard behavior. MSW controls the /api/repos response
 * to trigger redirects or allow navigation.
 */

// ---------------------------------------------------------------------------
// Mock all page components to avoid rendering the full app tree
// ---------------------------------------------------------------------------

vi.mock('@/components/shared/providers', () => ({
  Providers: ({ children }: { children: React.ReactNode }) => (
    <div data-testid="providers">{children}</div>
  ),
}))

vi.mock('@/components/layout/main-layout', () => ({
  MainLayout: ({ children }: { children: React.ReactNode }) => (
    <div data-testid="main-layout">{children}</div>
  ),
}))

vi.mock('@/app/page', () => ({
  default: () => <div data-testid="home-page">Home Page</div>,
}))

vi.mock('@/app/board/page', () => ({
  default: () => <div data-testid="board-page">Board Page</div>,
}))

vi.mock('@/app/diff/[taskId]/page', () => ({
  default: () => <div data-testid="diff-page">Diff Page</div>,
}))

vi.mock('@/app/repos/page', () => ({
  default: () => <div data-testid="repos-page">Repos Page</div>,
}))

vi.mock('@/app/settings/page', () => ({
  default: () => <div data-testid="settings-page">Settings Page</div>,
}))

// Both spec pages render SpecsWorkspace, which pulls in the Markdown renderer,
// whose import alone can take several seconds under a parallel test run.
vi.mock('@/app/specs/page', () => ({
  default: () => <div data-testid="specs-page">Specs Page</div>,
}))

vi.mock('@/app/specs/[specId]/page', () => ({
  default: () => <div data-testid="spec-detail-page">Spec Detail Page</div>,
}))

vi.mock('@/lib/auth', () => ({
  getAuthToken: vi.fn(() => 'test-token'),
}))

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

function mockReposEndpoint(repos: unknown[], status = 200) {
  server.use(
    http.get('*/api/repos', () => {
      if (status >= 400) {
        return HttpResponse.json({ error: 'Server error' }, { status })
      }
      return HttpResponse.json(repos)
    }),
  )
}

/**
 * Imports a fresh router instance. Since TanStack Router is stateful,
 * we reset modules and re-import to get a clean slate per test.
 */
async function createFreshRouter(initialPath: string) {
  // Dynamic import for fresh module each time
  const { createRouter, createMemoryHistory } = await import('@tanstack/react-router')

  // Import the route tree definition from the actual router module
  const routerModule = await import('../router')

  // TanStack Router v1 does not allow re-creating from an existing router's route tree
  // directly. Instead, we build a new router from the exported one's route tree.
  // The `router` export includes the full route tree with all guards.
  const freshRouter = createRouter({
    routeTree: routerModule.router.routeTree,
    history: createMemoryHistory({ initialEntries: [initialPath] }),
  })

  return freshRouter
}

async function renderRouter(initialPath: string) {
  const { RouterProvider } = await import('@tanstack/react-router')
  const freshRouter = await createFreshRouter(initialPath)

  let result: ReturnType<typeof render>
  await act(async () => {
    result = render(<RouterProvider router={freshRouter} />)
  })

  return { ...result!, router: freshRouter }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

describe('Router guards', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  describe('mainLayoutRoute beforeLoad', () => {
    it('allows navigation to /board when repos exist', async () => {
      mockReposEndpoint([{ id: 'repo-1', name: 'test-repo' }])

      await renderRouter('/board')

      await waitFor(
        () => {
          expect(screen.getByTestId('board-page')).toBeInTheDocument()
        },
        { timeout: 5000 },
      )
    })

    it('redirects to /repos when repos are empty', async () => {
      mockReposEndpoint([])

      await renderRouter('/board')

      await waitFor(
        () => {
          expect(screen.getByTestId('repos-page')).toBeInTheDocument()
        },
        { timeout: 5000 },
      )
    })

    it('redirects to /repos when API returns error', async () => {
      mockReposEndpoint([], 500)

      await renderRouter('/board')

      await waitFor(
        () => {
          expect(screen.getByTestId('repos-page')).toBeInTheDocument()
        },
        { timeout: 5000 },
      )
    })

    it('redirects to /repos when fetch throws network error', async () => {
      server.use(
        http.get('*/api/repos', () => {
          return HttpResponse.error()
        }),
      )

      await renderRouter('/board')

      await waitFor(
        () => {
          expect(screen.getByTestId('repos-page')).toBeInTheDocument()
        },
        { timeout: 5000 },
      )
    })

    describe('with a stored repo', () => {
      beforeEach(() => useRepoStore.getState().setSelectedRepoId('repo-1'))

      it.each([
        ['answers 401', () => HttpResponse.json({ error: 'Unauthorized' }, { status: 401 })],
        ['answers 502', () => new HttpResponse('Bad gateway', { status: 502 })],
        ['does not answer', () => HttpResponse.error()],
      ])('stays on the page when the API %s', async (_, answer) => {
        server.use(http.get('*/api/repos', answer))

        const { router } = await renderRouter('/specs/s1')

        expect(await screen.findByTestId('spec-detail-page', {}, { timeout: 5000 })).toBeInTheDocument()
        expect(router.state.location.pathname).toBe('/specs/s1')
        expect(useRepoStore.getState().selectedRepoId).toBe('repo-1')
      })

      it('drops it when the server has no repos', async () => {
        mockReposEndpoint([])

        await renderRouter('/board')

        expect(await screen.findByTestId('repos-page', {}, { timeout: 5000 })).toBeInTheDocument()
        expect(useRepoStore.getState().selectedRepoId).toBeNull()
      })
    })

    it('/repos knows the page to go back to', async () => {
      mockReposEndpoint([])

      const { router } = await renderRouter('/specs/s1')

      expect(await screen.findByTestId('repos-page', {}, { timeout: 5000 })).toBeInTheDocument()
      expect(router.state.location.search).toEqual({ from: '/specs/s1' })
    })

    it.each([
      ['/specs', 'specs-page'],
      ['/specs/s1', 'spec-detail-page'],
    ])('routes %s to its specs page (sibling routes, same screen)', async (path, testId) => {
      mockReposEndpoint([{ id: 'repo-1', name: 'test-repo' }])

      await renderRouter(path)

      await waitFor(
        () => {
          expect(screen.getByTestId(testId)).toBeInTheDocument()
        },
        { timeout: 5000 },
      )
    })

    it('allows navigation to /settings when repos exist', async () => {
      mockReposEndpoint([{ id: 'repo-1', name: 'test-repo' }])

      await renderRouter('/settings')

      await waitFor(
        () => {
          expect(screen.getByTestId('settings-page')).toBeInTheDocument()
        },
        { timeout: 5000 },
      )
    })
  })

  describe('setupRoute beforeLoad', () => {
    it('always redirects /setup to /repos', async () => {
      // Even with repos available, /setup should redirect
      mockReposEndpoint([{ id: 'repo-1', name: 'test-repo' }])

      await renderRouter('/setup')

      await waitFor(
        () => {
          expect(screen.getByTestId('repos-page')).toBeInTheDocument()
        },
        { timeout: 5000 },
      )
    })
  })

  describe('reposRoute', () => {
    it.each(['https://evil.example', '//evil.example', '/repos'])(
      'ignores a page to go back to that is not one of its own: %s',
      async (from) => {
        mockReposEndpoint([])

        const { router } = await renderRouter(`/repos?from=${encodeURIComponent(from)}`)

        expect(router.state.matches.at(-1)?.search).toEqual({ from: undefined })
      },
    )

    it('renders repos page directly (no guard)', async () => {
      // repos route has no beforeLoad guard
      mockReposEndpoint([])

      await renderRouter('/repos')

      await waitFor(
        () => {
          expect(screen.getByTestId('repos-page')).toBeInTheDocument()
        },
        { timeout: 5000 },
      )
    })
  })
})
