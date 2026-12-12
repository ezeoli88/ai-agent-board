import { describe, it, expect, vi } from 'vitest'
import { createMockChainTask, createMockTask } from '@/test/fixtures'
import { renderWithProviders, screen } from '@/test/test-utils'
import { TaskChat } from '../task-chat'

vi.mock('../../hooks/use-task-chat', () => ({
  useTaskChat: () => ({ entries: [], isConnected: true, status: 'idle', addUserMessage: vi.fn() }),
}))
vi.mock('../../hooks/use-task-actions', () => ({
  useTaskActions: () => ({ sendFeedback: { mutate: vi.fn(), isPending: false } }),
}))
vi.mock('sonner', () => ({ toast: { success: vi.fn(), error: vi.fn() } }))

Element.prototype.scrollIntoView = vi.fn()

const input = () => screen.queryByRole('textbox')

describe('TaskChat for spec kinds', () => {
  it('a spec task that is coding accepts messages', () => {
    renderWithProviders(<TaskChat task={createMockChainTask({ status: 'coding' })} />)
    expect(input()).toBeInTheDocument()
  })

  it.each(['draft', 'done', 'failed', 'canceled'] as const)('a %s spec task is read-only', (status) => {
    renderWithProviders(<TaskChat task={createMockChainTask({ status })} />)
    expect(input()).not.toBeInTheDocument()
  })

  it('a spec PR awaiting review keeps the input with the changes placeholder', () => {
    renderWithProviders(<TaskChat task={createMockChainTask({ kind: 'spec_pr', status: 'awaiting_review' })} />)
    expect(screen.getByPlaceholderText('Ask for changes on the whole branch…')).toBeInTheDocument()
  })

  it('a spec PR in another status is read-only unless coding', () => {
    renderWithProviders(<TaskChat task={createMockChainTask({ kind: 'spec_pr', status: 'pr_created' })} />)
    expect(input()).not.toBeInTheDocument()
  })

  it('a standard awaiting_review task is unchanged', () => {
    renderWithProviders(<TaskChat task={createMockTask({ status: 'awaiting_review' })} />)
    expect(screen.getByPlaceholderText('Send a message to the agent...')).toBeInTheDocument()
  })
})
