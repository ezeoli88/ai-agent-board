import type { ReactNode } from 'react'
import { render } from '@testing-library/react'
import { QueryClientProvider, type QueryClient } from '@tanstack/react-query'
import {
  Outlet,
  RouterProvider,
  createMemoryHistory,
  createRootRoute,
  createRoute,
  createRouter,
  useParams,
} from '@tanstack/react-router'
import { http, HttpResponse } from 'msw'
import { MainLayout } from '@/components/layout/main-layout'
import type { Repository } from '@/features/repos/types'
import { useRepoStore } from '@/features/repos/stores/repo-store'
import { useSpec } from '@/features/specs/hooks/use-spec'
import { useTask } from '@/features/tasks/hooks/use-task'
import { server } from './msw-server'
import { createTestQueryClient } from './test-utils'

/** Says which repo a page works with. */
function Page({ name, children }: { name: string; children?: ReactNode }) {
  const repo = useRepoStore((s) => s.selectedRepo)
  return (
    <div>
      <h1>{name}</h1>
      <p>Repo: {repo?.name ?? 'none'}</p>
      {children}
    </div>
  )
}

// Like the real pages, these two load their own spec or task.
function SpecPage() {
  const { specId } = useParams({ strict: false })
  const { data, error } = useSpec(specId ?? null)
  return <Page name="Spec page">{error ? 'Spec not found' : data?.title}</Page>
}

function DiffPage() {
  const { taskId } = useParams({ strict: false })
  const { data, error } = useTask(taskId ?? '')
  return <Page name="Diff page">{error ? 'Task not found' : data?.title}</Page>
}

/** Renders `MainLayout` with stand-in pages at the app's real paths. */
export function renderMainLayoutApp(
  initialEntry: string,
  { extra, queryClient = createTestQueryClient() }: { extra?: ReactNode; queryClient?: QueryClient } = {},
) {
  const rootRoute = createRootRoute({
    component: () => (
      <>
        {extra}
        <Outlet />
      </>
    ),
  })
  const layoutRoute = createRoute({
    getParentRoute: () => rootRoute,
    id: 'main-layout',
    component: () => (
      <MainLayout>
        <Outlet />
      </MainLayout>
    ),
  })
  const page = (path: string, component: () => ReactNode) =>
    createRoute({ getParentRoute: () => layoutRoute, path, component })
  const reposRoute = createRoute({
    getParentRoute: () => rootRoute,
    path: '/repos',
    component: () => <h1>Repos page</h1>,
  })

  const router = createRouter({
    routeTree: rootRoute.addChildren([
      reposRoute,
      layoutRoute.addChildren([
        page('/board', () => <Page name="Board page" />),
        page('/specs', () => <Page name="Specs page" />),
        page('/specs/$specId', SpecPage),
        page('/diff/$taskId', DiffPage),
      ]),
    ]),
    history: createMemoryHistory({ initialEntries: [initialEntry] }),
  })
  // Every page shown on the way: a redirect that corrects itself still counts.
  const visited: string[] = []
  router.subscribe('onResolved', ({ toLocation }) => visited.push(toLocation.pathname))

  render(
    <QueryClientProvider client={queryClient}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  )
  return { router, queryClient, visited }
}

/** The repositories the server has. Returns how many times the list was asked for. */
export function mockRepos(repos: Repository[]) {
  const calls = { list: 0 }
  server.use(
    http.get('*/api/repos', () => {
      calls.list++
      return HttpResponse.json(repos)
    }),
    http.get('*/api/repos/:id', ({ params }) => {
      const repo = repos.find((r) => r.id === params.id)
      return repo ? HttpResponse.json(repo) : HttpResponse.json({ message: 'Not found' }, { status: 404 })
    }),
  )
  return calls
}
