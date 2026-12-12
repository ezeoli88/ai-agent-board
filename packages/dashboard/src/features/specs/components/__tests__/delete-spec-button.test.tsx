import { createMockSpec } from '@/test/fixtures'
import { describe, it, expect, vi, beforeAll, beforeEach } from 'vitest'
import { screen, waitFor, within } from '@/test/test-utils'
import { renderWithProviders, renderWithRouterProviders, userEvent } from '@/test/test-utils'
import { http, HttpResponse } from 'msw'
import { toast } from 'sonner'
import { server } from '@/test/msw-server'
import { SPEC_STATUS_LABELS, type Spec, type SpecStatus } from '../../types'
import { DeleteSpecButton } from '../delete-spec-button'
import { SpecPanel } from '../workspace/spec-panel'

// ---------------------------------------------------------------------------
// Mocks
// ---------------------------------------------------------------------------

vi.mock('sonner', () => ({
  toast: {
    success: vi.fn(),
    error: vi.fn(),
    info: vi.fn(),
  },
}))

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

function buildSpec(status: SpecStatus, taskId: string | null = null): Spec {
  return createMockSpec({
    title: 'Migrate to Java',
    user_input: 'Migrate to Java',
    status,
    task_id: taskId,
  })
}

/** Serves GET and DELETE /api/specs/:id against shared state. */
function mockSpecApi(status: SpecStatus, taskId: string | null = null) {
  const state = { deleted: false, deleteCalls: 0 }
  server.use(
    http.get('*/api/specs/:id', () =>
      state.deleted
        ? HttpResponse.json({ message: 'Spec not found' }, { status: 404 })
        : HttpResponse.json(buildSpec(status, taskId))
    ),
    http.delete('*/api/specs/:id', () => {
      state.deleteCalls += 1
      state.deleted = true
      return new HttpResponse(null, { status: 204 })
    })
  )
  return state
}

type User = ReturnType<typeof userEvent.setup>

async function openConfirmDialog(user: User) {
  await user.click(await screen.findByRole('button', { name: /delete/i }))
  return screen.findByRole('alertdialog')
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

describe('DeleteSpecButton', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it('asks for confirmation and does nothing when the user keeps the spec', async () => {
    const api = mockSpecApi('draft')
    const onDeleted = vi.fn()
    const user = userEvent.setup()
    renderWithProviders(<DeleteSpecButton specId="spec-1" onDeleted={onDeleted} />)

    const dialog = await openConfirmDialog(user)
    expect(within(dialog).getByText(/can't be undone/i)).toBeInTheDocument()

    await user.click(within(dialog).getByRole('button', { name: /keep spec/i }))

    await waitFor(() => expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument())
    expect(api.deleteCalls).toBe(0)
    expect(onDeleted).not.toHaveBeenCalled()
  })

  it('styles the confirm button with the destructive variant', async () => {
    mockSpecApi('draft')
    const user = userEvent.setup()
    renderWithProviders(<DeleteSpecButton specId="spec-1" />)

    const dialog = await openConfirmDialog(user)
    const confirm = within(dialog).getByRole('button', { name: /delete spec/i })

    expect(confirm).toHaveAttribute('data-variant', 'destructive')
    expect(confirm).not.toHaveClass('bg-gradient-primary')
  })

  it('deletes the spec after confirmation, shows a toast and calls onDeleted', async () => {
    const api = mockSpecApi('draft')
    const onDeleted = vi.fn()
    const user = userEvent.setup()
    renderWithProviders(<DeleteSpecButton specId="spec-1" onDeleted={onDeleted} />)

    const dialog = await openConfirmDialog(user)
    await user.click(within(dialog).getByRole('button', { name: /delete spec/i }))

    await waitFor(() => expect(toast.success).toHaveBeenCalledWith('Spec deleted'))
    expect(api.deleteCalls).toBe(1)
    expect(onDeleted).toHaveBeenCalledTimes(1)
    expect(toast.error).not.toHaveBeenCalled()
  })

  it('shows an error toast with the server message and keeps the spec when deleting fails', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => {})
    server.use(
      http.delete('*/api/specs/:id', () =>
        HttpResponse.json({ message: 'Database error' }, { status: 500 })
      )
    )
    const onDeleted = vi.fn()
    const user = userEvent.setup()
    renderWithProviders(<DeleteSpecButton specId="spec-1" onDeleted={onDeleted} />)

    const dialog = await openConfirmDialog(user)
    await user.click(within(dialog).getByRole('button', { name: /delete spec/i }))

    await waitFor(() =>
      expect(toast.error).toHaveBeenCalledWith('Failed to delete spec', {
        description: 'Database error',
      })
    )
    expect(onDeleted).not.toHaveBeenCalled()
    expect(toast.success).not.toHaveBeenCalled()
    expect(screen.getByRole('button', { name: /delete/i })).toBeEnabled()
  })
})

describe('SpecPanel — Delete control', () => {
  beforeAll(() => {
    // jsdom does not implement scrollIntoView (used by the refine conversation).
    if (!Element.prototype.scrollIntoView) {
      Element.prototype.scrollIntoView = () => {}
    }
  })

  beforeEach(() => {
    vi.clearAllMocks()
    server.use(http.get('*/api/specs/:id/attachments', () => HttpResponse.json([])))
  })

  function renderPanel() {
    return renderWithRouterProviders(<SpecPanel specId="spec-1" />, {
      routePath: '/specs/$specId',
      initialEntry: '/specs/spec-1',
    })
  }

  it.each<SpecStatus>(['draft', 'failed', 'cancelled', 'ready'])(
    'shows the control when the spec is %s and has no task',
    async (status) => {
      mockSpecApi(status)
      renderPanel()

      expect(await screen.findByText(SPEC_STATUS_LABELS[status])).toBeInTheDocument()
      expect(screen.getByRole('button', { name: /delete/i })).toBeInTheDocument()
    }
  )

  it('hides the control while the agent is generating (Stop agent is shown instead)', async () => {
    mockSpecApi('generating')
    renderPanel()

    expect(await screen.findByRole('button', { name: /stop agent/i })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: /delete/i })).not.toBeInTheDocument()
  })

  it('shows the control when a task was created from the spec (the task stays)', async () => {
    mockSpecApi('ready', 'task-1')
    renderPanel()

    expect(await screen.findByText(SPEC_STATUS_LABELS.ready)).toBeInTheDocument()
    expect(screen.getByRole('button', { name: /delete/i })).toBeInTheDocument()
  })

  it('goes back to the spec list after deleting the spec', async () => {
    const api = mockSpecApi('draft')
    const user = userEvent.setup()
    const { router } = renderPanel()

    const dialog = await openConfirmDialog(user)
    await user.click(within(dialog).getByRole('button', { name: /delete spec/i }))

    await waitFor(() => expect(router.state.location.pathname).toBe('/specs'))
    expect(api.deleteCalls).toBe(1)
    expect(toast.success).toHaveBeenCalledWith('Spec deleted')
  })
})
