import { beforeEach, describe, expect, it, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import { createMockSpec } from '@/test/fixtures'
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

  it('keeps the unsent message of each spec when the user switches between them', async () => {
    const s3 = { ...s1, id: 's3', title: 'Third spec' }
    server.use(
      http.get('*/api/specs', () => HttpResponse.json([s1, s3])),
      http.get('*/api/specs/s3', () => HttpResponse.json(s3)),
    )
    const user = userEvent.setup()
    const { router } = renderWithRouterProviders(<SpecsWorkspace />, {
      routePath: '/specs/$specId',
      initialEntry: '/specs/s1',
    })
    const list = await screen.findByRole('navigation', { name: 'Specs' })
    const open = async (title: string, id: string) => {
      await user.click(within(list).getByRole('button', { name: new RegExp(title) }))
      await waitFor(() => expect(router.state.location.pathname).toBe(`/specs/${id}`))
      return screen.findByRole('textbox', { name: 'Your answer' })
    }

    await user.type(await screen.findByRole('textbox', { name: 'Your answer' }), 'Only admins')
    const other = await open('Third spec', 's3')
    expect(other).toHaveValue('')
    await user.type(other, 'In EUR')

    expect(await open('Refining spec', 's1')).toHaveValue('Only admins')
    expect(await open('Third spec', 's3')).toHaveValue('In EUR')
  })

  // The page is no longer left when the server refuses a request, so it has to say why.
  it('says so when the server refuses the requests', async () => {
    const refuse = () =>
      HttpResponse.json(
        { error: 'Unauthorized', message: 'Valid authentication token required' },
        { status: 401 },
      )
    server.use(http.get('*/api/specs', refuse), http.get('*/api/specs/s1', refuse))
    renderWithRouterProviders(<SpecsWorkspace />, {
      routePath: '/specs/$specId',
      initialEntry: '/specs/s1',
    })

    expect(await screen.findByText('Valid authentication token required')).toBeInTheDocument()
    expect(screen.getByRole('heading', { name: "Couldn't load this spec" })).toBeInTheDocument()
    expect(await screen.findByText('Failed to load specs')).toBeInTheDocument()
  })

  it('shows the empty state when no spec is selected', async () => {
    renderWithRouterProviders(<SpecsWorkspace />, { routePath: '/specs', initialEntry: '/specs' })

    expect(await screen.findByText('Select a spec or create a new one.')).toBeInTheDocument()
    expect(await screen.findByRole('button', { name: /Refining spec/ })).not.toHaveAttribute(
      'aria-current',
    )
  })
})
