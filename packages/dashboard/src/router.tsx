import { createRouter, createRoute, createRootRoute, Outlet, redirect } from '@tanstack/react-router'
import { Providers } from '@/components/shared/providers'
import { MainLayout } from '@/components/layout/main-layout'
import { useRepoStore } from '@/features/repos/stores/repo-store'
import { toReturnPath } from '@/features/repos/utils/return-path'
import { getAuthToken } from '@/lib/auth'
import { parseTaskParam } from '@/features/tasks/utils/drawer-search'

// Lazy imports for pages to enable code splitting
import HomePage from '@/app/page'
import BoardPage from '@/app/board/page'
import DiffPage from '@/app/diff/[taskId]/page'
import ReposPage from '@/app/repos/page'
import SettingsPage from '@/app/settings/page'
import McpSetupPage from '@/app/mcp-setup/page'
import SpecsPage from '@/app/specs/page'
import SpecDetailPage from '@/app/specs/[specId]/page'

// Root route - wraps everything with Providers
const rootRoute = createRootRoute({
  component: () => (
    <Providers>
      <Outlet />
    </Providers>
  ),
})

/** Whether the server has any repository, or null when it does not say (request failed). */
async function fetchHasRepos(): Promise<boolean | null> {
  const API_BASE_URL = import.meta.env.VITE_API_BASE_URL || window.location.origin
  const authToken = getAuthToken()
  const headers: HeadersInit = {
    'Content-Type': 'application/json',
    ...(authToken ? { Authorization: `Bearer ${authToken}` } : {}),
  }

  try {
    const response = await fetch(`${API_BASE_URL}/api/repos`, { headers, cache: 'no-store' })
    if (!response.ok) return null
    const repos: unknown = await response.json()
    return Array.isArray(repos) && repos.length > 0
  } catch {
    return null
  }
}

// Layout route for pages that use MainLayout (Header + content)
const mainLayoutRoute = createRoute({
  getParentRoute: () => rootRoute,
  id: 'main-layout',
  // Every page in here needs a repo. MainLayout checks which one; this only
  // stops the pages when there is none to choose from.
  beforeLoad: async ({ location }) => {
    const hasRepos = await fetchHasRepos()
    if (hasRepos) return

    const { selectedRepoId, setSelectedRepo } = useRepoStore.getState()
    // A failed request says nothing about the selected repo: the page shows the error
    if (hasRepos === null && selectedRepoId) return

    if (selectedRepoId) setSelectedRepo(null)
    throw redirect({ to: '/repos', search: { from: toReturnPath(location.pathname) } })
  },
  component: () => (
    <MainLayout>
      <Outlet />
    </MainLayout>
  ),
})

// Index route - smart redirect based on repos
const indexRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/',
  component: HomePage,
})

// Board route
const boardRoute = createRoute({
  getParentRoute: () => mainLayoutRoute,
  path: '/board',
  // The task whose drawer is open: /board?task=<id>
  validateSearch: (search: Record<string, unknown>): { task?: string } => {
    const task = parseTaskParam(search.task)
    return task ? { task } : {}
  },
  component: BoardPage,
})

// Diff route
const diffRoute = createRoute({
  getParentRoute: () => mainLayoutRoute,
  path: '/diff/$taskId',
  component: DiffPage,
})

// Repos route (no MainLayout - has its own full-page layout)
const reposRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/repos',
  // The page to go back to after choosing a repo
  validateSearch: (search: Record<string, unknown>): { from?: string } => ({
    from: toReturnPath(search.from),
  }),
  component: ReposPage,
})

// Setup route - redirect to /repos
const setupRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/setup',
  beforeLoad: () => {
    throw redirect({ to: '/repos' })
  },
})

// Settings route
const settingsRoute = createRoute({
  getParentRoute: () => mainLayoutRoute,
  path: '/settings',
  component: SettingsPage,
})

// MCP Setup route (standalone - no repo guard, accessible from /repos)
const mcpSetupRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/mcp-setup',
  component: McpSetupPage,
})

// Specs route
const specsRoute = createRoute({
  getParentRoute: () => mainLayoutRoute,
  path: '/specs',
  component: SpecsPage,
})

// Spec detail route
const specDetailRoute = createRoute({
  getParentRoute: () => mainLayoutRoute,
  path: '/specs/$specId',
  component: SpecDetailPage,
})

// Build route tree
const routeTree = rootRoute.addChildren([
  indexRoute,
  reposRoute,
  setupRoute,
  mcpSetupRoute,
  mainLayoutRoute.addChildren([
    boardRoute,
    specsRoute,
    specDetailRoute,
    diffRoute,
    settingsRoute,
  ]),
])

// Create and export router
export const router = createRouter({ routeTree })

// Type registration for TanStack Router
declare module '@tanstack/react-router' {
  interface Register {
    router: typeof router
  }
}
