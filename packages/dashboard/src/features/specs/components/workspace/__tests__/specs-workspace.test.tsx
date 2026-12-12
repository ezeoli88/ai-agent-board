import { beforeAll, beforeEach, describe, expect, it, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import { createMockSpec } from '@/test/fixtures'
import { installRadixSelectPolyfills } from '@/test/radix-select-polyfills'
import { renderWithRouterProviders, screen, userEvent, waitFor, within } from '@/test/test-utils'
import { useRepoStore } from '@/features/repos/stores/repo-store'
import { SpecsWorkspace } from '../specs-workspace'

vi.mock('sonner', () => ({ toast: { error: vi.fn(), success: vi.fn() } }))

const s1 = createMockSpec({ id: 's1', title: 'Refining spec', stage: 'refine', status: 'draft' })
const s2 = createMockSpec({
  id: 's2',
  title: 'Sent spec',
  stage: 'sent',
  status: 'ready',
  task_id: 'task-2',
  final_spec: '# Sent document',
})

function mockApi() {
  server.use(
    http.get('*/api/specs', () => HttpResponse.json([s1, s2])),
    http.get('*/api/specs/s1', () => HttpResponse.json(s1)),
    http.get('*/api/specs/s2', () => HttpResponse.json(s2)),
    http.get('*/api/specs/:id/attachments', () => HttpResponse.json([])),
    // The New Spec dialog is mounted (closed) and loads these.
    http.get('*/api/setup/agents', () => HttpResponse.json({ agents: [] })),
    http.get('*/api/setup/settings', () => HttpResponse.json({ default_agent_type: null })),
  )
}

describe('SpecsWorkspace', () => {
  beforeAll(() => {
    // ScrollArea (Radix) needs ResizeObserver; RefineConversation scrolls to its end.
    installRadixSelectPolyfills()
    Element.prototype.scrollIntoView = vi.fn()
  })

  beforeEach(() => {
    useRepoStore.setState({ selectedRepoId: 'repo-1' })
    mockApi()
  })

  it('opens the spec from the URL with Clarify idea as the current step', async () => {
    renderWithRouterProviders(<SpecsWorkspace />, {
      routePath: '/specs/$specId',
      initialEntry: '/specs/s1',
    })

    const stepper = await screen.findByRole('list', { name: 'Spec progress' })
    const current = within(stepper)
      .getAllByRole('listitem')
      .find((li) => li.getAttribute('aria-current') === 'step')
    expect(current).toHaveTextContent('Clarify idea')
    // The list on the left marks the open spec.
    const list = await screen.findByRole('navigation', { name: 'Specs' })
    expect(within(list).getByRole('button', { name: /Refining spec/ })).toHaveAttribute(
      'aria-current',
      'true',
    )
  })

  it('selecting another spec in the list navigates to it', async () => {
    const user = userEvent.setup()
    const { router } = renderWithRouterProviders(<SpecsWorkspace />, {
      routePath: '/specs/$specId',
      initialEntry: '/specs/s1',
    })

    const list = await screen.findByRole('navigation', { name: 'Specs' })
    await user.click(within(list).getByRole('button', { name: /Sent spec/ }))

    await waitFor(() => expect(router.state.location.pathname).toBe('/specs/s2'))
    expect(await screen.findByRole('heading', { name: 'Sent document' })).toBeInTheDocument()
  })

  it('shows the empty state when no spec is selected', async () => {
    renderWithRouterProviders(<SpecsWorkspace />, { routePath: '/specs', initialEntry: '/specs' })

    expect(await screen.findByText('Select a spec or create a new one.')).toBeInTheDocument()
    expect(await screen.findByRole('button', { name: /Refining spec/ })).not.toHaveAttribute(
      'aria-current',
    )
  })
})
