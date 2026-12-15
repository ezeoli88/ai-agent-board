import { describe, it, expect, vi, beforeEach } from 'vitest'
import { createMockChainTask, createMockTask } from '@/test/fixtures'
import { renderWithProviders, screen, userEvent } from '@/test/test-utils'
import type { Task } from '@/features/tasks/types'
import DiffPage from '../[taskId]/page'

const { current, openEditor } = vi.hoisted(() => ({
  current: { task: undefined as unknown as Task | undefined },
  openEditor: { mutate: vi.fn(), isPending: false },
}))
vi.mock('@/features/tasks/hooks/use-task', () => ({
  useTask: () => ({ data: current.task, isLoading: false, error: null }),
}))
vi.mock('@/features/tasks/hooks/use-open-editor', () => ({ useOpenEditor: () => openEditor }))
vi.mock('@/features/tasks/components/task-diff', () => ({ TaskDiff: () => null, TaskDiffSkeleton: () => null }))
vi.mock('@tanstack/react-router', () => ({
  useParams: () => ({ taskId: 't1' }),
  Link: ({
    children,
    to,
    search,
    ...props
  }: {
    children: React.ReactNode
    to: string
    search?: Record<string, string>
  }) => (
    <a href={search ? `${to}?${new URLSearchParams(search)}` : to} {...props}>{children}</a>
  ),
}))

const button = () => screen.queryByRole('button', { name: 'Open in VS Code' })

describe('Diff page', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    openEditor.isPending = false
  })

  it.each([
    ['done spec task', createMockChainTask({ id: 't1', status: 'done' })],
    ['conflicted spec PR', createMockChainTask({ id: 't1', kind: 'spec_pr', status: 'merge_conflicts' })],
    ['standard task in review', createMockTask({ id: 't1', status: 'awaiting_review' })],
    ['done standard task', createMockTask({ id: 't1', status: 'done' })],
    ['canceled standard task', createMockTask({ id: 't1', status: 'canceled' })],
  ])('opens a %s in VS Code from the header', async (_name, task) => {
    current.task = task
    const user = userEvent.setup()
    renderWithProviders(<DiffPage />)
    expect(screen.getByRole('link', { name: 'Back to Board' })).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Open in VS Code' }))
    expect(openEditor.mutate).toHaveBeenCalledTimes(1)
  })

  it.each([
    ['draft spec task', createMockChainTask({ id: 't1', status: 'draft' })],
    ['draft standard task', createMockTask({ id: 't1', status: 'draft' })],
  ])('has no button for a %s', (_name, task) => {
    current.task = task
    renderWithProviders(<DiffPage />)
    expect(screen.getByRole('link', { name: 'Back to Board' })).toBeInTheDocument()
    expect(button()).not.toBeInTheDocument()
  })

  it('links the task in the breadcrumb to its drawer on the board', () => {
    current.task = createMockTask({ id: 't1', title: 'Fix the login', status: 'done' })
    renderWithProviders(<DiffPage />)
    expect(screen.getByRole('link', { name: 'Fix the login' })).toHaveAttribute('href', '/board?task=t1')
    // The rest of the breadcrumb and the button still go to the plain board
    expect(screen.getByRole('link', { name: 'Tasks' })).toHaveAttribute('href', '/board')
    expect(screen.getByRole('link', { name: 'Back to Board' })).toHaveAttribute('href', '/board')
  })

  it('shows it is opening', () => {
    current.task = createMockChainTask({ id: 't1', status: 'done' })
    openEditor.isPending = true
    renderWithProviders(<DiffPage />)
    expect(screen.getByRole('button', { name: 'Opening VS Code...' })).toBeDisabled()
  })

  it('has no button when the task does not exist', () => {
    current.task = undefined
    renderWithProviders(<DiffPage />)
    expect(screen.getByText('Task Not Found')).toBeInTheDocument()
    expect(button()).not.toBeInTheDocument()
  })
})
