import { describe, it, expect, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { renderWithRouterProviders, screen } from '@/test/test-utils'
import { server } from '@/test/msw-server'
import { createMockTask } from '@/test/fixtures'
import { useTaskUIStore } from '@/features/tasks/stores/task-ui-store'
import SpecsPage from '../page'
import SpecDetailPage from '../[specId]/page'

// The specs workspace has its own tests; stub it so this file covers what the
// pages themselves mount.
vi.mock('@/features/specs', () => ({
  SpecsWorkspace: () => <div data-testid="specs-workspace" />,
}))

describe('SpecsPage', () => {
  it.each([
    ['/specs', '/specs', SpecsPage],
    ['/specs/$specId', '/specs/s1', SpecDetailPage],
  ])('%s renders the specs workspace', async (routePath, initialEntry, Page) => {
    renderWithRouterProviders(<Page />, { routePath, initialEntry })

    expect(await screen.findByTestId('specs-workspace')).toBeInTheDocument()
  })

  it('shows the task drawer that "View task" opens for a sent spec', async () => {
    const task = createMockTask({
      id: 'task-1',
      status: 'draft',
      description: 'Migrate the backend to Java',
    })
    server.use(
      http.get('*/api/tasks/:id', () => HttpResponse.json(task)),
      // The drawer's agent selector loads these.
      http.get('*/api/setup/agents', () => HttpResponse.json({ agents: [] })),
      http.get('*/api/setup/settings', () => HttpResponse.json({ default_agent_type: null }))
    )
    useTaskUIStore.getState().openDrawer('task-1')

    renderWithRouterProviders(<SpecDetailPage />, {
      routePath: '/specs/$specId',
      initialEntry: '/specs/s1',
    })

    expect(await screen.findByRole('dialog')).toBeInTheDocument()
    expect(await screen.findByText('Migrate the backend to Java')).toBeInTheDocument()
  })
})
