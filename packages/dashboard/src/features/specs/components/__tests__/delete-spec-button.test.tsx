import { createMockChainTask, createMockSpec } from '@/test/fixtures'
import { describe, it, expect, vi, beforeEach } from 'vitest'
import { screen, waitFor, within } from '@/test/test-utils'
import { renderWithProviders, renderWithRouterProviders, userEvent } from '@/test/test-utils'
import { http, HttpResponse } from 'msw'
import { toast } from 'sonner'
import { server } from '@/test/msw-server'
import { taskKeys } from '@/features/tasks/hooks/query-keys'
import { useDraftStore } from '@/stores/draft-store'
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
  const state = { deleted: false, deleteCalls: 0, readsOnceDeleted: 0 }
  server.use(
    http.get('*/api/specs/:id', () => {
      if (!state.deleted) return HttpResponse.json(buildSpec(status, taskId))
      state.readsOnceDeleted += 1
      return HttpResponse.json({ message: 'Spec not found' }, { status: 404 })
    }),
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
    await new Promise((resolve) => setTimeout(resolve, 50)) // a read of it would have started by now
    expect(api.readsOnceDeleted).toBe(0)
    expect(onDeleted).toHaveBeenCalledTimes(1)
    expect(toast.error).not.toHaveBeenCalled()
  })

  it('does not read the Spec PR card again when the server says it was deleted', async () => {
    let reads = 0
    let answerDelete = () => {}
    server.use(
      http.get('*/api/specs/:id', () =>
        HttpResponse.json(createMockSpec({ stage: 'sent', branch_name: 'spec/x', pr_task_id: 'pr-1' })),
      ),
      http.get('*/api/tasks/pr-1', () => {
        reads += 1
        return HttpResponse.json(createMockChainTask({ id: 'pr-1', kind: 'spec_pr', status: 'awaiting_review' }))
      }),
      http.delete('*/api/specs/:id', async () => {
        await new Promise<void>((resolve) => (answerDelete = resolve))
        return new HttpResponse(null, { status: 204 })
      }),
    )
    const user = userEvent.setup()
    const { queryClient } = renderWithProviders(<DeleteSpecButton specId="spec-1" />)
    const dialog = await openConfirmDialog(user)
    await waitFor(() => expect(reads).toBe(1))
    await user.click(within(dialog).getByRole('button', { name: /delete spec/i }))
    expect(await screen.findByRole('button', { name: 'Deleting...' })).toBeInTheDocument()

    // The `task deleted` event comes before the answer (`useDataInvalidation`)
    await queryClient.invalidateQueries({ queryKey: taskKeys.detail('pr-1') })
    answerDelete()
    await waitFor(() => expect(toast.success).toHaveBeenCalledWith('Spec deleted'))
    expect(reads).toBe(1)
  })

  it('also deletes what the user wrote in its chats and did not send', async () => {
    mockSpecApi('draft')
    const { setText } = useDraftStore.getState()
    setText('spec-refine:spec-1', 'EUR')
    setText('spec-adjust:spec-1', 'Split T002')
    setText('spec-refine:spec-2', 'Stripe')
    const user = userEvent.setup()
    renderWithProviders(<DeleteSpecButton specId="spec-1" />)

    const dialog = await openConfirmDialog(user)
    await user.click(within(dialog).getByRole('button', { name: /delete spec/i }))

    await waitFor(() => expect(useDraftStore.getState().texts).toEqual({ 'spec-refine:spec-2': 'Stripe' }))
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

describe('DeleteSpecButton says what goes and what stays', () => {
  const PLANNED = 'This permanently deletes the spec, its chat and its attachments.'
  const SENT = 'This permanently deletes the spec, its chat and its attachments, and the cards of its tasks.'
  const SENT_WITH_CARD =
    'This permanently deletes the spec, its chat and its attachments, the cards of its tasks and its Spec PR card.'
  const STAYS =
    'The branch spec/x and its commits stay in your repository, and any uncommitted changes stay in your checkout.'
  const PR_STAYS = 'Its pull request is not closed: it stays as it is on GitHub or GitLab.'
  const FINAL = "This can't be undone."

  const chain = { stage: 'sent', status: 'ready', branch_name: 'spec/x', base_branch: 'main' } as const
  const withCard = { ...chain, pr_task_id: 'pr-1' } as const

  it.each<[string, Partial<Spec>, string | null, string[]]>([
    ['is still planned', { stage: 'validate', status: 'ready' }, null, [PLANNED, 'Your checkout is not touched.', FINAL]],
    ['stopped while coding', { ...chain, status: 'failed' }, null, [SENT, STAYS, FINAL]],
    ['has a Spec PR card without a PR', withCard, null, [SENT_WITH_CARD, STAYS, FINAL]],
    ['has a PR', withCard, 'https://github.com/o/r/pull/1', [SENT_WITH_CARD, STAYS, PR_STAYS, FINAL]],
    [
      'is closed and had a PR',
      { ...withCard, stage: 'closed', status: 'cancelled' },
      'https://github.com/o/r/pull/1',
      [SENT_WITH_CARD, STAYS, PR_STAYS, FINAL],
    ],
    [
      'became a single task (before spec chains)',
      { stage: 'sent', status: 'ready', task_id: 'task-9' },
      null,
      [PLANNED, 'The task created from it stays.', 'Your checkout is not touched.', FINAL],
    ],
  ])('for a spec that %s', async (_name, overrides, prUrl, text) => {
    const user = userEvent.setup()
    server.use(
      http.get('*/api/specs/:id', () => HttpResponse.json(createMockSpec(overrides))),
      http.get('*/api/tasks/pr-1', () =>
        HttpResponse.json(createMockChainTask({ id: 'pr-1', kind: 'spec_pr', status: 'pr_created', pr_url: prUrl })),
      ),
    )
    renderWithProviders(<DeleteSpecButton specId="spec-1" />)

    const dialog = await openConfirmDialog(user)
    await waitFor(() => expect(dialog).toHaveAccessibleDescription(text.join(' ')))
  })
})

describe('SpecPanel — Delete control', () => {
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
    expect(api.readsOnceDeleted).toBe(0)
  })
})
