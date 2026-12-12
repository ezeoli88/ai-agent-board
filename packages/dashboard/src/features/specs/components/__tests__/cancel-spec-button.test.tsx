import { createMockSpec } from '@/test/fixtures'
import { describe, it, expect, vi, beforeAll, beforeEach } from 'vitest'
import { screen, waitFor, within } from '@/test/test-utils'
import { renderWithProviders, renderWithRouterProviders, userEvent } from '@/test/test-utils'
import { http, HttpResponse, delay } from 'msw'
import { toast } from 'sonner'
import { server } from '@/test/msw-server'
import { SPEC_STATUS_LABELS, type Spec, type SpecStatus } from '../../types'
import { CancelSpecButton } from '../cancel-spec-button'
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

function buildSpec(status: SpecStatus): Spec {
  return createMockSpec({
    title: 'Notification system',
    user_input: 'Notification system',
    status,
  })
}

/** Serves GET /api/specs/:id and POST /api/specs/:id/cancel against shared state. */
function mockSpecApi(initialStatus: SpecStatus) {
  const state = { status: initialStatus, cancelCalls: 0 }
  server.use(
    http.get('*/api/specs/:id', () => HttpResponse.json(buildSpec(state.status))),
    http.post('*/api/specs/:id/cancel', () => {
      state.cancelCalls += 1
      state.status = 'cancelled'
      return HttpResponse.json({ status: 'cancelled' })
    })
  )
  return state
}

type User = ReturnType<typeof userEvent.setup>

async function openConfirmDialog(user: User) {
  await user.click(await screen.findByRole('button', { name: /stop agent/i }))
  return screen.findByRole('alertdialog')
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

describe('CancelSpecButton', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it('asks for confirmation and does nothing when the user keeps the agent running', async () => {
    const api = mockSpecApi('generating')
    const user = userEvent.setup()
    renderWithProviders(<CancelSpecButton specId="spec-1" />)

    const dialog = await openConfirmDialog(user)
    expect(
      within(dialog).getByText(
        'This stops the current run. Your messages and the last saved version of the spec are kept, and you can retry from here.',
      ),
    ).toBeInTheDocument()

    await user.click(within(dialog).getByRole('button', { name: /keep running/i }))

    await waitFor(() => expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument())
    expect(api.cancelCalls).toBe(0)
  })

  it('styles the confirm button with the destructive variant, not the primary gradient', async () => {
    mockSpecApi('generating')
    const user = userEvent.setup()
    renderWithProviders(<CancelSpecButton specId="spec-1" />)

    const dialog = await openConfirmDialog(user)
    const confirm = within(dialog).getByRole('button', { name: /stop agent/i })

    expect(confirm).toHaveAttribute('data-variant', 'destructive')
    expect(confirm).toHaveClass('bg-destructive')
    // .bg-gradient-primary is unlayered CSS, so it would paint over bg-destructive.
    expect(confirm).not.toHaveClass('bg-gradient-primary')
  })

  it('cancels the spec after confirmation and shows a success toast', async () => {
    const api = mockSpecApi('generating')
    const user = userEvent.setup()
    renderWithProviders(<CancelSpecButton specId="spec-1" />)

    const dialog = await openConfirmDialog(user)
    await user.click(within(dialog).getByRole('button', { name: /stop agent/i }))

    await waitFor(() => expect(toast.success).toHaveBeenCalledWith('Agent stopped', expect.anything()))
    expect(api.cancelCalls).toBe(1)
    expect(toast.error).not.toHaveBeenCalled()
  })

  it('disables the trigger and shows a pending label while the request is in flight', async () => {
    server.use(
      http.post('*/api/specs/:id/cancel', async () => {
        await delay(100)
        return HttpResponse.json({ status: 'cancelled' })
      })
    )
    const user = userEvent.setup()
    renderWithProviders(<CancelSpecButton specId="spec-1" />)

    const dialog = await openConfirmDialog(user)
    await user.click(within(dialog).getByRole('button', { name: /stop agent/i }))

    const pendingButton = await screen.findByRole('button', { name: /stopping/i })
    expect(pendingButton).toBeDisabled()

    await waitFor(() => expect(screen.getByRole('button', { name: /stop agent/i })).toBeEnabled())
  })

  it('shows an error toast with the server message when cancelling fails', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => {})
    server.use(
      http.post('*/api/specs/:id/cancel', () =>
        HttpResponse.json({ message: 'Spec not found' }, { status: 404 })
      )
    )
    const user = userEvent.setup()
    renderWithProviders(<CancelSpecButton specId="spec-1" />)

    const dialog = await openConfirmDialog(user)
    await user.click(within(dialog).getByRole('button', { name: /stop agent/i }))

    await waitFor(() =>
      expect(toast.error).toHaveBeenCalledWith('Failed to stop the agent', {
        description: 'Spec not found',
      })
    )
    expect(toast.success).not.toHaveBeenCalled()
    // The trigger is usable again so the user can retry.
    expect(screen.getByRole('button', { name: /stop agent/i })).toBeEnabled()
  })
})

describe('SpecPanel — Stop agent control', () => {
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

  it('shows the control while the spec is generating', async () => {
    mockSpecApi('generating')
    renderPanel()

    expect(await screen.findByRole('button', { name: /stop agent/i })).toBeInTheDocument()
  })

  it.each<SpecStatus>(['draft', 'ready', 'failed', 'cancelled'])(
    'hides the control when the spec is %s',
    async (status) => {
      mockSpecApi(status)
      renderPanel()

      // Wait for the spec to load: the header badge shows its status label.
      expect(await screen.findByText(SPEC_STATUS_LABELS[status])).toBeInTheDocument()
      expect(screen.queryByRole('button', { name: /stop agent/i })).not.toBeInTheDocument()
    }
  )

  it('refreshes the badge to Cancelled and removes the control after cancelling', async () => {
    const api = mockSpecApi('generating')
    const user = userEvent.setup()
    renderPanel()

    const dialog = await openConfirmDialog(user)
    await user.click(within(dialog).getByRole('button', { name: /stop agent/i }))

    await waitFor(() =>
      expect(screen.queryByRole('button', { name: /stop agent|stopping/i })).not.toBeInTheDocument()
    )
    expect(screen.getByText('Cancelled')).toBeInTheDocument()
    expect(api.cancelCalls).toBe(1)
    expect(toast.success).toHaveBeenCalledWith('Agent stopped', expect.anything())
  })
})
