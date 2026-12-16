import { describe, it, expect, vi, beforeEach } from 'vitest'
import { http, HttpResponse } from 'msw'
import { toast } from 'sonner'
import { server } from '@/test/msw-server'
import { renderWithProviders, screen, userEvent, waitFor, within } from '@/test/test-utils'
import { createMockChainTask, createMockTask, resetTaskCounter } from '@/test/fixtures'
import { TaskActions } from '../task-actions'
import type { Task } from '../../types'

const idle = () => ({ mutate: vi.fn(), mutateAsync: vi.fn(), isPending: false })
const approve = idle()

// Only the other actions are mocked: Merge locally goes through the network, answered by msw
vi.mock('../../hooks/use-task-actions', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../../hooks/use-task-actions')>()),
  useTaskActions: () => ({
    execute: idle(),
    approve,
    approvePlan: idle(),
    cancel: idle(),
    extend: idle(),
    requestChanges: idle(),
    markPRMerged: idle(),
    markPRClosed: idle(),
    retry: idle(),
    deleteTask: idle(),
    cleanupWorktree: idle(),
    sendFeedback: idle(),
  }),
}))
vi.mock('@/hooks/use-browser-notifications', () => ({
  useBrowserNotifications: () => ({ requestPermission: vi.fn(), sendNotification: vi.fn() }),
}))
vi.mock('sonner', () => ({ toast: { success: vi.fn(), error: vi.fn(), info: vi.fn(), warning: vi.fn() } }))
vi.mock('@tanstack/react-router', () => ({
  useRouter: () => ({ navigate: vi.fn() }),
  Link: ({ children, to }: { children: React.ReactNode; to: string }) => <a href={to}>{children}</a>,
}))
vi.mock('../edit-task-dialog', () => ({ EditTaskDialog: () => null }))
vi.mock('../feedback-form', () => ({ FeedbackForm: () => null }))

const AVAILABLE = {
  available: true,
  task_branch: 'feature/task-1',
  target_branch: 'main',
  repo_path: 'C:/repos/app',
}

/** Answers GET merge-local for `task` with `info`; returns whether it was asked. */
function answerInfo(task: Task, info: object) {
  const asked = { count: 0 }
  server.use(
    http.get(`*/api/tasks/${task.id}/merge-local`, () => {
      asked.count++
      return HttpResponse.json(info)
    }),
  )
  return asked
}

function reviewedTask() {
  return createMockTask({ status: 'awaiting_review' })
}

describe('Merge locally', () => {
  beforeEach(() => {
    resetTaskCounter()
    vi.clearAllMocks()
  })

  it('takes the place of Create PR when the repository has no GitHub or GitLab remote', async () => {
    const task = reviewedTask()
    answerInfo(task, AVAILABLE)

    renderWithProviders(<TaskActions task={task} />)

    expect(await screen.findByRole('button', { name: /Merge locally/i })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: /Create PR/i })).not.toBeInTheDocument()
  })

  it('leaves Create PR when the server does not offer it', async () => {
    const task = reviewedTask()
    const asked = answerInfo(task, { available: false, reason: "The repository's origin is https://github.com/acme/app.git. Use Create PR." })

    renderWithProviders(<TaskActions task={task} />)

    await waitFor(() => expect(asked.count).toBe(1))
    expect(screen.getByRole('button', { name: /Create PR/i })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: /Merge locally/i })).not.toBeInTheDocument()
  })

  it('is not asked about for a task that is not in review', () => {
    const task = createMockTask({ status: 'coding' })
    const asked = answerInfo(task, AVAILABLE)

    renderWithProviders(<TaskActions task={task} />)

    expect(asked.count).toBe(0)
    expect(screen.queryByRole('button', { name: /Merge locally/i })).not.toBeInTheDocument()
  })

  it('says what it merges into what, and merges only once confirmed', async () => {
    const user = userEvent.setup()
    const task = reviewedTask()
    answerInfo(task, AVAILABLE)
    const merged = { count: 0 }
    server.use(
      http.post(`*/api/tasks/${task.id}/merge-local`, () => {
        merged.count++
        return HttpResponse.json({
          status: 'done',
          merge: 'fast_forward',
          commit: 'abc1234',
          task_branch: 'feature/task-1',
          target_branch: 'main',
          repo_path: 'C:/repos/app',
          checkout: 'C:/repos/app',
          message: 'Merged feature/task-1 into main in C:/repos/app (fast-forward).',
          warnings: [],
        })
      }),
    )
    renderWithProviders(<TaskActions task={task} />)

    await user.click(await screen.findByRole('button', { name: /Merge locally/i }))

    const dialog = await screen.findByRole('alertdialog')
    expect(dialog).toHaveTextContent('This merges feature/task-1 into main of C:/repos/app.')
    expect(merged.count).toBe(0)

    await user.click(within(dialog).getByRole('button', { name: 'Merge locally' }))

    await waitFor(() =>
      expect(toast.success).toHaveBeenCalledWith('Merged feature/task-1 into main in C:/repos/app (fast-forward).'),
    )
    expect(merged.count).toBe(1)
    expect(approve.mutate).not.toHaveBeenCalled()
  })

  it("shows the server's reason when it refuses", async () => {
    const user = userEvent.setup()
    const task = reviewedTask()
    answerInfo(task, AVAILABLE)
    const reason =
      'main is checked out in C:/repos/app, which has uncommitted changes. Commit or stash them first, then click Merge locally again.'
    server.use(
      http.post(`*/api/tasks/${task.id}/merge-local`, () =>
        HttpResponse.json(
          { error: 'Conflict', message: reason, code: 'DIRTY_TREE', details: [{ field: 'files', message: 'README.md' }] },
          { status: 409 },
        ),
      ),
    )
    renderWithProviders(<TaskActions task={task} />)

    await user.click(await screen.findByRole('button', { name: /Merge locally/i }))
    await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Merge locally' }))

    await waitFor(() =>
      expect(toast.error).toHaveBeenCalledWith(reason, expect.objectContaining({ description: 'README.md' })),
    )
    expect(toast.success).not.toHaveBeenCalled()
  })

  it('offers both Create PR and Merge locally on a Spec PR when the repo has a hosted remote', async () => {
    const task = createMockChainTask({ kind: 'spec_pr', status: 'awaiting_review' })
    answerInfo(task, {
      available: true,
      task_branch: 'spec/migrate-py',
      target_branch: 'main',
      repo_path: 'C:/repos/app',
      has_hosted_remote: true,
    })

    renderWithProviders(<TaskActions task={task} variant="compact" />)

    expect(await screen.findByRole('button', { name: /Merge locally/i })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: /Create PR/i })).toBeInTheDocument()
  })

  it('replaces Create PR with Merge locally on a Spec PR when the repo has no hosted remote', async () => {
    const task = createMockChainTask({ kind: 'spec_pr', status: 'awaiting_review' })
    answerInfo(task, {
      available: true,
      task_branch: 'spec/migrate-py',
      target_branch: 'main',
      repo_path: 'C:/repos/app',
      has_hosted_remote: false,
    })

    renderWithProviders(<TaskActions task={task} variant="compact" />)

    expect(await screen.findByRole('button', { name: /Merge locally/i })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: /Create PR/i })).not.toBeInTheDocument()
  })
})
