import { afterEach, describe, it, expect, vi } from 'vitest'
import { createMockChainTask, createMockTask } from '@/test/fixtures'
import { renderWithProviders, screen } from '@/test/test-utils'
import type { ChatEntry } from '../../hooks/use-task-chat'
import { TaskChat } from '../task-chat'

const { chat } = vi.hoisted(() => ({ chat: { entries: [] as ChatEntry[] } }))
vi.mock('../../hooks/use-task-chat', () => ({
  useTaskChat: () => ({ entries: chat.entries, isConnected: true, status: 'idle', addUserMessage: vi.fn() }),
}))
vi.mock('../../hooks/use-task-actions', () => ({
  useTaskActions: () => ({ sendFeedback: { mutate: vi.fn(), isPending: false } }),
}))
vi.mock('sonner', () => ({ toast: { success: vi.fn(), error: vi.fn() } }))

Element.prototype.scrollIntoView = vi.fn()

const input = () => screen.queryByRole('textbox')

describe('TaskChat for spec kinds', () => {
  afterEach(() => {
    chat.entries = []
  })

  it.each(['spec_task', 'spec_pr', 'standard'] as const)('reads the block that ends a run only on a spec card (%s)', (kind) => {
    const content = '---TASK_RESULT_START---\n{"result":"done","tests":"pass","notes":"Added it."}\n---TASK_RESULT_END---'
    chat.entries = [
      { type: 'message', data: { id: 'm1', role: 'assistant', content, timestamp: '2026-12-13T09:00:00Z' } },
    ]
    const task = kind === 'standard' ? createMockTask({ status: 'done' }) : createMockChainTask({ kind, status: 'done' })
    renderWithProviders(<TaskChat task={task} />)
    // The agent's Markdown shows each line break as `<br>`
    expect(screen.getByText(/Added it\./).innerHTML).toBe(kind === 'standard' ? content.replace(/\n/g, '<br>') : 'Added it.')
  })

  it('a spec task that is coding accepts messages, if its agent takes them', () => {
    renderWithProviders(<TaskChat task={createMockChainTask({ status: 'coding', agent_type: 'copilot' })} />)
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

  it('a canceled standard task takes messages, as its Cancel dialog says', () => {
    renderWithProviders(<TaskChat task={createMockTask({ status: 'canceled' })} />)
    expect(screen.getByPlaceholderText('Send a message to the agent...')).toBeInTheDocument()
  })

  it('a spec PR with merge conflicts is read-only and never asks to click Start', () => {
    renderWithProviders(<TaskChat task={createMockChainTask({ kind: 'spec_pr', status: 'merge_conflicts' })} />)
    expect(input()).not.toBeInTheDocument()
    expect(screen.queryByText(/Click Start/)).not.toBeInTheDocument()
    expect(screen.getByText('No agent output to show.')).toBeInTheDocument()
  })

  it('leaves the reason of a conflict to the card of a spec PR, and shows it for a standard task', () => {
    const conflicted = { status: 'merge_conflicts', error: 'Conflicts with main in 2 files' } as const
    const { unmount } = renderWithProviders(
      <TaskChat task={createMockChainTask({ kind: 'spec_pr', ...conflicted })} />,
    )
    expect(screen.queryByText(conflicted.error)).not.toBeInTheDocument()
    unmount()
    renderWithProviders(<TaskChat task={createMockTask(conflicted)} />)
    expect(screen.getByText(conflicted.error)).toBeInTheDocument()
  })

  it.each(['spec_task', 'spec_pr'] as const)('a canceled %s still says why', (kind) => {
    renderWithProviders(<TaskChat task={createMockChainTask({ kind, status: 'canceled', error: 'Chain canceled' })} />)
    expect(screen.getByText('Chain canceled')).toBeInTheDocument()
  })

  it.each([
    ['canceled', 'Task canceled', false],
    ['failed', 'Task failed', true],
  ] as const)('the banner of a %s task is red only for a failure', (status, title, isRed) => {
    renderWithProviders(<TaskChat task={createMockTask({ status, error: 'Why it ended' })} />)
    const heading = screen.getByText(title)
    const classes = [heading, heading.closest('.border-b')!].map((element) => element.className).join(' ')
    expect(/\bred-/.test(classes)).toBe(isRed)
  })
})

describe('TaskChat while the agent works', () => {
  const RUNNING = [
    ['standard', 'planning'],
    ['standard', 'coding'],
    ['standard', 'in_progress'],
    ['spec_task', 'coding'],
    ['spec_pr', 'coding'],
  ] as const
  const REASONS = {
    standard:
      "The agent can't take messages while it works: wait for it to finish, or cancel the task and then send your message.",
    spec_task:
      "The agent can't take messages while it works: once the Spec PR card is in review, ask for changes there.",
    spec_pr: "The agent can't take messages while it works: ask for changes when this card is in review.",
  }

  it.each(RUNNING)('says why there is no box, and what to do instead (%s, %s)', (kind, status) => {
    for (const agent_type of ['claude-code', 'codex', 'gemini', null] as const) {
      const { unmount } = renderWithProviders(<TaskChat task={createMockTask({ kind, status, agent_type })} />)
      expect(input()).not.toBeInTheDocument()
      expect(screen.getByText(REASONS[kind])).toBeInTheDocument()
      expect(screen.getByText('Waiting for agent output...')).toBeInTheDocument()
      unmount()
    }
  })

  it.each(RUNNING)('keeps the box of an agent that takes messages (%s, %s)', (kind, status) => {
    for (const agent_type of ['copilot', 'minimax'] as const) {
      const { unmount } = renderWithProviders(<TaskChat task={createMockTask({ kind, status, agent_type })} />)
      expect(input()).toBeEnabled()
      expect(screen.queryByText(REASONS[kind])).not.toBeInTheDocument()
      unmount()
    }
  })

  it.each(['plan_review', 'awaiting_review', 'changes_requested', 'merge_conflicts', 'canceled'] as const)(
    'keeps the box of a standard task that is %s, whatever its agent',
    (status) => {
      renderWithProviders(<TaskChat task={createMockTask({ status, agent_type: 'claude-code' })} />)
      expect(input()).toBeEnabled()
    },
  )
})
