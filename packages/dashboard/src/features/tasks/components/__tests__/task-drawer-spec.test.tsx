import { describe, it, expect, vi, beforeEach } from 'vitest'
import { createMockChainTask, createMockTask } from '@/test/fixtures'
import { renderWithProviders, screen } from '@/test/test-utils'
import { useTaskUIStore } from '../../stores/task-ui-store'
import type { Task } from '../../types'
import { TaskDrawer } from '../task-drawer'

const { current } = vi.hoisted(() => ({ current: { task: null as unknown as Task } }))
vi.mock('../../hooks/use-task', () => ({ useTask: () => ({ data: current.task, isLoading: false }) }))
vi.mock('../../hooks/use-update-task', () => ({ useUpdateTask: () => ({ mutateAsync: vi.fn(), isPending: false }) }))
vi.mock('../task-chat', () => ({ TaskChat: () => <div data-testid="chat" /> }))
vi.mock('../agent-model-selector', () => ({ AgentModelSelector: () => <div data-testid="model-selector" /> }))
vi.mock('../task-actions', () => ({ TaskActions: () => <div data-testid="actions" /> }))
vi.mock('../spec-task-info', () => ({ SpecTaskInfo: () => <div data-testid="spec-info" /> }))
vi.mock('sonner', () => ({ toast: { success: vi.fn(), error: vi.fn() } }))

describe('TaskDrawer for spec kinds', () => {
  beforeEach(() => {
    useTaskUIStore.getState().openDrawer('t1')
  })

  it('hides the model selector and the inline edit, shows the spec info', () => {
    current.task = createMockChainTask({ id: 't1', status: 'coding', description: 'Plain text body' })
    renderWithProviders(<TaskDrawer />)
    expect(screen.queryByTestId('model-selector')).not.toBeInTheDocument()
    expect(screen.getByTestId('spec-info')).toBeInTheDocument()
    expect(screen.getByText('Plain text body')).toBeInTheDocument()
    expect(screen.queryByTitle('Click to edit')).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Plain text body' })).not.toBeInTheDocument()
  })

  it('keeps the model selector and the edit affordance on a standard task', () => {
    current.task = createMockTask({ id: 't1', status: 'draft', description: 'Plain text body' })
    renderWithProviders(<TaskDrawer />)
    expect(screen.getByTestId('model-selector')).toBeInTheDocument()
    expect(screen.queryByTestId('spec-info')).not.toBeInTheDocument()
    expect(screen.getByTitle('Click to edit')).toBeInTheDocument()
  })

  it('shows neutral copy for a draft spec task and keeps the Start copy for a standard draft', () => {
    current.task = createMockChainTask({ id: 't1', status: 'draft' })
    const { unmount } = renderWithProviders(<TaskDrawer />)
    expect(screen.getByText('Waiting for the chain to run this task.')).toBeInTheDocument()
    expect(screen.queryByText(/Click Start/)).not.toBeInTheDocument()
    unmount()

    current.task = createMockTask({ id: 't1', status: 'draft' })
    renderWithProviders(<TaskDrawer />)
    expect(screen.getByText('Click Start to begin chatting with the agent.')).toBeInTheDocument()
    expect(screen.queryByText('Waiting for the chain to run this task.')).not.toBeInTheDocument()
  })
})
