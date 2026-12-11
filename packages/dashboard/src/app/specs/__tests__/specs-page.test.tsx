import { describe, it, expect, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { renderWithRouterProviders, screen } from '@/test/test-utils'
import { server } from '@/test/msw-server'
import { createMockTask } from '@/test/fixtures'
import { useTaskUIStore } from '@/features/tasks/stores/task-ui-store'
import SpecsPage from '../page'

// The spec board, spec drawer and New Spec dialog have their own tests; stub
// them so this file covers what the page itself mounts.
vi.mock('@/features/specs', () => ({
  SpecBoardView: () => <div data-testid="spec-board" />,
  SpecDrawer: () => null,
  CreateSpecDialog: () => null,
}))

describe('SpecsPage', () => {
  it('shows the task drawer that a Result card opens for its linked task', async () => {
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

    renderWithRouterProviders(<SpecsPage />, { routePath: '/specs', initialEntry: '/specs' })

    expect(await screen.findByRole('dialog')).toBeInTheDocument()
    expect(await screen.findByText('Migrate the backend to Java')).toBeInTheDocument()
  })
})
