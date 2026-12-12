import { describe, it, expect, vi, afterEach } from 'vitest'
import { screen } from '@/test/test-utils'
import { renderWithProviders, userEvent } from '@/test/test-utils'
import { createMockChainTask, createMockTask } from '@/test/fixtures'
import { TaskActions } from '../task-actions'

const idle = { mutate: vi.fn(), isPending: false }
vi.mock('../../hooks/use-task-actions', () => ({
  useTaskActions: () => ({
    execute: idle, approve: idle, approvePlan: idle, cancel: idle, extend: idle,
    requestChanges: idle, markPRMerged: idle, markPRClosed: idle, retry: idle,
    deleteTask: idle, cleanupWorktree: idle, sendFeedback: idle,
  }),
}))
vi.mock('../../hooks/use-start-task', () => ({ useStartTask: () => ({ mutate: vi.fn(), isPending: false }) }))
vi.mock('../../hooks/use-open-editor', () => ({ useOpenEditor: () => ({ mutate: vi.fn(), isPending: false }) }))
vi.mock('../../hooks/use-resolve-conflicts', () => ({ useResolveConflicts: () => ({ mutate: vi.fn(), isPending: false }) }))
vi.mock('@/hooks/use-browser-notifications', () => ({
  useBrowserNotifications: () => ({ requestPermission: vi.fn(), sendNotification: vi.fn() }),
}))
vi.mock('sonner', () => ({ toast: { success: vi.fn(), error: vi.fn(), info: vi.fn() } }))
vi.mock('@tanstack/react-router', () => ({
  Link: ({ children, to, ...props }: { children: React.ReactNode; to: string }) => (
    <a href={to} {...props}>{children}</a>
  ),
}))
vi.mock('../edit-task-dialog', () => ({ EditTaskDialog: () => <div data-testid="edit-dialog" /> }))
vi.mock('../feedback-form', () => ({ FeedbackForm: () => null }))
vi.mock('@/features/specs/components/workspace/retry-chain-dialog', () => ({
  RetryChainDialog: ({ specId, order, open }: { specId: string; order: number; open: boolean }) =>
    open ? <div role="dialog" aria-label="retry-dialog">{`${specId}:${order}`}</div> : null,
}))

const names = () => screen.queryAllByRole('button').map((b) => b.textContent?.trim())

describe('TaskActions for spec kinds', () => {
  afterEach(() => vi.clearAllMocks())

  it.each(['draft', 'done'] as const)('spec_task %s has no actions', (status) => {
    renderWithProviders(<TaskActions task={createMockChainTask({ status })} variant="compact" />)
    expect(screen.queryByRole('button', { name: /Start|Delete|Edit|Execute|Retry|Cancel/ })).not.toBeInTheDocument()
  })

  it('spec_task coding offers Cancel only', () => {
    renderWithProviders(<TaskActions task={createMockChainTask({ status: 'coding' })} variant="compact" />)
    expect(screen.getByRole('button', { name: /Cancel/ })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: /Delete|Start|Execute/ })).not.toBeInTheDocument()
  })

  it.each(['failed', 'canceled'] as const)('spec_task %s offers Retry without Delete/Start/Execute', async (status) => {
    const user = userEvent.setup()
    renderWithProviders(
      <TaskActions task={createMockChainTask({ status, spec_id: 'spec-9', spec_order: 2 })} variant="compact" />,
    )
    expect(screen.queryByRole('button', { name: /Delete|Start|Execute/ })).not.toBeInTheDocument()
    expect(screen.queryByText('spec-9:2')).not.toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: /Retry/ }))
    expect(screen.getByText('spec-9:2')).toBeInTheDocument()
    expect(idle.mutate).not.toHaveBeenCalled()
  })

  it('spec_pr awaiting_review offers Create PR without Delete', () => {
    renderWithProviders(
      <TaskActions task={createMockChainTask({ kind: 'spec_pr', status: 'awaiting_review' })} variant="compact" />,
    )
    expect(screen.getByRole('button', { name: /Create PR/ })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: /Delete/ })).not.toBeInTheDocument()
  })

  it('spec_pr pr_created offers View PR, Merged, Closed and no Request Changes', () => {
    renderWithProviders(
      <TaskActions
        task={createMockChainTask({ kind: 'spec_pr', status: 'pr_created', pr_url: 'https://github.com/o/r/pull/1' })}
        variant="compact"
      />,
    )
    expect(screen.getByRole('link', { name: /View PR/ })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: /Mark as Merged/ })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: /Mark as Closed/ })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: /Request Changes/ })).not.toBeInTheDocument()
  })

  it('spec_pr coding offers Cancel', () => {
    renderWithProviders(
      <TaskActions task={createMockChainTask({ kind: 'spec_pr', status: 'coding' })} variant="compact" />,
    )
    expect(screen.getByRole('button', { name: /Cancel/ })).toBeInTheDocument()
  })

  it('spec kinds never offer Edit Task', () => {
    renderWithProviders(<TaskActions task={createMockChainTask({ status: 'draft' })} variant="compact" />)
    expect(screen.queryByRole('button', { name: /Edit Task/ })).not.toBeInTheDocument()
    expect(names()).toEqual([])
  })

  it('a standard draft still offers Edit, Start and Delete', () => {
    renderWithProviders(<TaskActions task={createMockTask({ status: 'draft' })} variant="compact" />)
    expect(screen.getByRole('button', { name: /Edit Task/ })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: /Start/ })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: /Delete Task/ })).toBeInTheDocument()
  })
})
