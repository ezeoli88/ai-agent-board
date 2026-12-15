import { createMockChainTask, createMockSpec } from '@/test/fixtures'
import { describe, it, expect, vi, beforeEach } from 'vitest'
import { act, screen, waitFor, within } from '@/test/test-utils'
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

function buildSpec(status: SpecStatus, overrides: Partial<Spec> = {}): Spec {
  return createMockSpec({
    title: 'Notification system',
    user_input: 'Notification system',
    status,
    ...overrides,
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

/** The same for a spec that is implementing: cancelling only asks its run to stop. */
function mockImplementingApi(overrides: Partial<Spec> = {}) {
  const state = {
    spec: buildSpec('generating', { stage: 'sent', branch_name: 'spec/x', base_branch: 'main', ...overrides }),
    cancelled: [] as string[],
  }
  server.use(
    http.get('*/api/specs/:id', () => HttpResponse.json(state.spec)),
    http.get('*/api/tasks', () => HttpResponse.json([createMockChainTask({ status: 'coding' })])),
    http.post('*/api/specs/:id/cancel', ({ params }) => {
      state.cancelled.push(String(params.id))
      return HttpResponse.json({ status: 'cancel_requested' })
    }),
  )
  return state
}

const TASK_RUN_TEXT =
  'This stops the running task, and no further task starts. The commits already made stay on the spec branch. The unfinished changes of this task stay uncommitted in your checkout, and you can Retry from here.'
const PR_RUN_TEXT =
  'This stops what is running on the Spec PR card (its checks or your change request), and the card goes back to review. The commits already made stay on the spec branch. Any unfinished changes stay uncommitted in your checkout.'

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
    mockSpecApi('generating')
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
    mockSpecApi('generating')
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

describe('CancelSpecButton on a spec that is implementing', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it.each([
    ['a task runs', {}, TASK_RUN_TEXT],
    ['the Spec PR card runs', { pr_task_id: 'pr-1' }, PR_RUN_TEXT],
  ])('says what stops and what stays when %s', async (_name, overrides, text) => {
    const api = mockImplementingApi(overrides)
    const user = userEvent.setup()
    renderWithProviders(<CancelSpecButton specId="spec-1" />)

    const dialog = await openConfirmDialog(user)
    await waitFor(() => expect(dialog).toHaveAccessibleDescription(text))
    expect(api.cancelled).toEqual([])
  })

  it('says it was asked to stop, not that it is cancelled, and waits for the run to end', async () => {
    const api = mockImplementingApi()
    const user = userEvent.setup()
    renderWithProviders(<CancelSpecButton specId="spec-1" />)

    const dialog = await openConfirmDialog(user)
    await user.click(within(dialog).getByRole('button', { name: /stop agent/i }))

    await waitFor(() =>
      expect(toast.info).toHaveBeenCalledWith('Stopping the agent', {
        description: 'The spec updates when its run ends.',
      }),
    )
    expect(toast.success).not.toHaveBeenCalled()
    expect(api.cancelled).toEqual(['spec-1'])
    // The run has not ended, so there is nothing else to ask for
    expect(screen.getByRole('button', { name: 'Stopping...' })).toBeDisabled()
  })
})

describe('SpecPanel — Stop agent control', () => {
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

  it('keeps the dialog open when the chain moves on, saying what would stop now', async () => {
    const api = mockImplementingApi({ updated_at: '2026-12-13T10:00:00Z' })
    const user = userEvent.setup()
    const { queryClient } = renderPanel()
    const refresh = () => act(() => queryClient.invalidateQueries())

    const dialog = await openConfirmDialog(user)
    expect(dialog).toHaveAccessibleDescription(TASK_RUN_TEXT)

    // The next task
    api.spec = { ...api.spec, updated_at: '2026-12-13T10:05:00Z' }
    await refresh()
    expect(dialog).toBeInTheDocument()
    expect(dialog).toHaveAccessibleDescription(TASK_RUN_TEXT)

    // The last task ended, and the checks started
    api.spec = { ...api.spec, pr_task_id: 'pr-1' }
    await refresh()
    await waitFor(() => expect(dialog).toHaveAccessibleDescription(PR_RUN_TEXT))
    expect(dialog).toBeInTheDocument()
    await user.click(within(dialog).getByRole('button', { name: /stop agent/i }))
    await waitFor(() => expect(api.cancelled).toEqual(['spec-1']))
  })

  const control = () => screen.queryByRole('button', { name: /stop agent|stopping/i })

  it('gives way to Retry once the stopped run ends, even when no event says so', async () => {
    const api = mockImplementingApi()
    const user = userEvent.setup()
    renderPanel()
    const dialog = await openConfirmDialog(user)
    await user.click(within(dialog).getByRole('button', { name: /stop agent/i }))
    expect(await screen.findByRole('button', { name: 'Stopping...' })).toBeDisabled()

    // Nothing is invalidated here: the panel has to find out by itself
    api.spec = { ...api.spec, status: 'cancelled' }
    await waitFor(() => expect(control()).not.toBeInTheDocument(), { timeout: 5_000 })
    expect(screen.getByText('Cancelled')).toBeInTheDocument()
    expect(await screen.findByRole('button', { name: 'Retry' })).toBeEnabled()
  }, 10_000)

  it('shows where the spec is at once when its run had already ended', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => {})
    const api = mockImplementingApi()
    const message = 'No agent is running for this spec.'
    server.use(
      http.post('*/api/specs/:id/cancel', () => {
        api.spec = { ...api.spec, status: 'failed' }
        return HttpResponse.json({ error: 'Conflict', message }, { status: 409 })
      }),
    )
    const user = userEvent.setup()
    renderPanel()
    const dialog = await openConfirmDialog(user)
    await user.click(within(dialog).getByRole('button', { name: /stop agent/i }))

    // Within waitFor's 1 second: sooner than the next 3-second check
    await waitFor(() => expect(control()).not.toBeInTheDocument())
    expect(await screen.findByRole('button', { name: 'Retry' })).toBeEnabled()
    expect(toast.error).toHaveBeenCalledWith('Failed to stop the agent', { description: message })
  })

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
