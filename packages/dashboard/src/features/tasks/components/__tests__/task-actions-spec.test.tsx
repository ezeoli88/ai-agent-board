import { describe, it, expect, vi, afterEach } from 'vitest'
import { screen, within } from '@/test/test-utils'
import { renderWithProviders, userEvent } from '@/test/test-utils'
import { createMockChainTask, createMockTask } from '@/test/fixtures'
import type { TaskStatus } from '../../types'
import { TaskActions } from '../task-actions'

const { idle, execute, retry, cancel, deleteTask, markPRMerged, markPRClosed, start, approve, openEditor, startMerge, resolveConflicts, backToReview, markDone, runChecks } = vi.hoisted(() => {
  const mutation = () => ({ mutate: vi.fn(), isPending: false })
  return {
    idle: mutation(),
    execute: mutation(),
    retry: mutation(),
    cancel: mutation(),
    deleteTask: mutation(),
    markPRMerged: mutation(),
    markPRClosed: mutation(),
    start: mutation(),
    approve: mutation(),
    openEditor: mutation(),
    startMerge: mutation(),
    resolveConflicts: mutation(),
    backToReview: mutation(),
    markDone: mutation(),
    runChecks: mutation(),
  }
})
vi.mock('../../hooks/use-task-actions', () => ({
  useTaskActions: () => ({
    execute, approve, approvePlan: idle, cancel, extend: idle,
    requestChanges: idle, markPRMerged, markPRClosed, retry,
    deleteTask, cleanupWorktree: idle, sendFeedback: idle,
  }),
  // Only for standard tasks, which are not these
  useMergeLocally: () => ({ info: undefined, merge: idle }),
}))
vi.mock('../../hooks/use-start-task', () => ({ useStartTask: () => start }))
vi.mock('../../hooks/use-open-editor', () => ({ useOpenEditor: () => openEditor }))
vi.mock('../../hooks/use-start-merge', () => ({ useStartMerge: () => startMerge }))
vi.mock('../../hooks/use-resolve-conflicts', () => ({ useResolveConflicts: () => resolveConflicts }))
vi.mock('../../hooks/use-back-to-review', () => ({ useBackToReview: () => backToReview }))
vi.mock('../../hooks/use-mark-done', () => ({ useMarkDone: () => markDone }))
vi.mock('../../hooks/use-run-checks', () => ({ useRunChecks: () => runChecks }))
vi.mock('@/hooks/use-browser-notifications', () => ({
  useBrowserNotifications: () => ({ requestPermission: vi.fn(), sendNotification: vi.fn() }),
}))
vi.mock('sonner', () => ({ toast: { success: vi.fn(), error: vi.fn(), info: vi.fn() } }))
vi.mock('@tanstack/react-router', () => ({
  // Fills the route's params into its path, as the router does
  Link: ({ children, to, params = {}, ...props }: { children: React.ReactNode; to: string; params?: Record<string, string> }) => (
    <a href={Object.entries(params).reduce((path, [name, value]) => path.replace(`$${name}`, value), to)} {...props}>
      {children}
    </a>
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
  afterEach(() => {
    vi.clearAllMocks()
    for (const mutation of [idle, approve, openEditor, startMerge, resolveConflicts, backToReview]) {
      mutation.isPending = false
    }
  })

  it.each(['draft', 'done'] as const)('spec_task %s has no actions', (status) => {
    renderWithProviders(<TaskActions task={createMockChainTask({ status })} variant="compact" />)
    expect(screen.queryByRole('button', { name: /Start|Delete|Edit|Execute|Retry|Cancel/ })).not.toBeInTheDocument()
  })

  it('a done spec_task links to its own diff', () => {
    renderWithProviders(
      <TaskActions task={createMockChainTask({ id: 'task-7', status: 'done' })} variant="compact" />,
    )
    expect(screen.getByRole('link', { name: 'Diff' })).toHaveAttribute('href', '/diff/task-7')
    expect(names()).toEqual(['Open in VS Code'])
  })

  it('a done standard task without a PR links to its diff', () => {
    renderWithProviders(
      <TaskActions task={createMockTask({ id: 'task-8', status: 'done', pr_url: null })} variant="compact" />,
    )
    expect(screen.getByRole('link', { name: 'Diff' })).toHaveAttribute('href', '/diff/task-8')
  })

  it('a draft spec_task shows neither buttons nor a Diff link', () => {
    renderWithProviders(<TaskActions task={createMockChainTask({ status: 'draft' })} variant="compact" />)
    expect(names()).toEqual([])
    expect(screen.queryByRole('link', { name: 'Diff' })).not.toBeInTheDocument()
  })

  it.each(['coding', 'awaiting_review', 'pr_created', 'done'] as const)('a %s spec_pr links to its diff', (status) => {
    renderWithProviders(
      <TaskActions task={createMockChainTask({ id: 'pr-1', kind: 'spec_pr', status })} variant="compact" />,
    )
    expect(screen.getByRole('link', { name: 'Diff' })).toHaveAttribute('href', '/diff/pr-1')
  })

  it.each(['draft', 'backlog', 'failed', 'canceled'] as const)(
    'a %s standard task without a base commit (no worktree) has no Diff link',
    (status) => {
      renderWithProviders(<TaskActions task={createMockTask({ status, base_commit: null })} variant="compact" />)
      expect(screen.queryByRole('link', { name: 'Diff' })).not.toBeInTheDocument()
    },
  )

  // The base commit is recorded once the run's worktree exists, which keeps the changes made so far
  it.each(['failed', 'canceled'] as const)('a %s standard task that ran in its worktree links to its diff', (status) => {
    renderWithProviders(
      <TaskActions task={createMockTask({ id: 'task-9', status, base_commit: 'abc123' })} variant="compact" />,
    )
    expect(screen.getByRole('link', { name: 'Diff' })).toHaveAttribute('href', '/diff/task-9')
    expect(screen.getByRole('button', { name: /Delete Task/ })).toBeInTheDocument()
  })

  // Chain cards keep their rule: their uncommitted work is in the user's checkout, never shown as theirs
  it.each(['failed', 'canceled'] as const)('a %s spec_task has no Diff link, even with a base commit', (status) => {
    renderWithProviders(
      <TaskActions task={createMockChainTask({ status, base_commit: 'abc123' })} variant="compact" />,
    )
    expect(screen.queryByRole('link', { name: 'Diff' })).not.toBeInTheDocument()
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
    for (const other of [cancel, deleteTask, markPRClosed, idle]) expect(other.mutate).not.toHaveBeenCalled()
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

describe('Open in VS Code on spec cards', () => {
  afterEach(() => {
    vi.clearAllMocks()
    openEditor.isPending = false
    approve.isPending = false
  })

  const button = () => screen.queryByRole('button', { name: 'Open in VS Code' })

  it.each([
    ['spec_task', 'coding'],
    ['spec_task', 'failed'],
    ['spec_task', 'canceled'],
    ['spec_task', 'done'],
    ['spec_pr', 'coding'],
    ['spec_pr', 'awaiting_review'],
    ['spec_pr', 'approved'],
    ['spec_pr', 'pr_created'],
    ['spec_pr', 'done'],
  ] as const)('a %s in %s offers it', async (kind, status) => {
    const user = userEvent.setup()
    renderWithProviders(<TaskActions task={createMockChainTask({ kind, status })} variant="compact" />)
    await user.click(screen.getByRole('button', { name: 'Open in VS Code' }))
    expect(openEditor.mutate).toHaveBeenCalledTimes(1)
  })

  it('a draft has none, and neither does a conflicted PR, where Resolve opens it', () => {
    const { unmount } = renderWithProviders(
      <TaskActions task={createMockChainTask({ status: 'draft' })} variant="compact" />,
    )
    expect(button()).not.toBeInTheDocument()
    unmount()
    renderWithProviders(
      <TaskActions task={createMockChainTask({ kind: 'spec_pr', status: 'merge_conflicts' })} variant="compact" />,
    )
    expect(button()).not.toBeInTheDocument()
  })

  it.each(['awaiting_review', 'failed', 'done', 'merge_conflicts'] as const)(
    'a standard task in %s has none in the drawer',
    (status) => {
      renderWithProviders(<TaskActions task={createMockTask({ status })} variant="compact" />)
      expect(button()).not.toBeInTheDocument()
    },
  )

  it('shows it is opening and blocks the other actions', () => {
    openEditor.isPending = true
    renderWithProviders(
      <TaskActions task={createMockChainTask({ kind: 'spec_pr', status: 'awaiting_review' })} variant="compact" />,
    )
    expect(screen.getByRole('button', { name: 'Opening VS Code...' })).toBeDisabled()
    expect(screen.getByRole('button', { name: 'Create PR' })).toBeDisabled()
  })

  it('is blocked while the PR is being created', () => {
    approve.isPending = true
    renderWithProviders(
      <TaskActions task={createMockChainTask({ kind: 'spec_pr', status: 'awaiting_review' })} variant="compact" />,
    )
    expect(screen.getByRole('button', { name: 'Creating PR...' })).toBeDisabled()
    expect(button()).toBeDisabled()
  })
})

describe('An approved spec PR', () => {
  const renderApproved = (conflict_files: string | null) =>
    renderWithProviders(
      <TaskActions
        task={createMockChainTask({ kind: 'spec_pr', status: 'approved', conflict_files })}
        variant="compact"
      />,
    )

  it.each(['["a.ts"]', '[]'])('works on the merge while it has conflict files (%s)', (files) => {
    renderApproved(files)
    expect(screen.getByText('Working on the merge...')).toBeInTheDocument()
    expect(screen.queryByText('Creating the pull request...')).not.toBeInTheDocument()
    expect(names()).toEqual([])
  })

  it('creates the pull request otherwise', () => {
    renderApproved(null)
    expect(screen.getByText('Creating the pull request...')).toBeInTheDocument()
    expect(names()).toEqual(['Open in VS Code'])
  })
})

describe('A spec PR in merge_conflicts', () => {
  const ACTIONS = ['Resolve in VS Code', 'Conflicts resolved', 'Back to review']
  const renderCard = () =>
    renderWithProviders(
      <TaskActions
        task={createMockChainTask({ id: 'pr-1', kind: 'spec_pr', status: 'merge_conflicts' })}
        variant="compact"
      />,
    )

  afterEach(() => {
    vi.clearAllMocks()
    for (const mutation of [startMerge, resolveConflicts, backToReview]) mutation.isPending = false
  })

  it('offers the three steps and the Diff, and no Cancel', () => {
    renderCard()
    expect(names()).toEqual(ACTIONS)
    expect(screen.getByRole('link', { name: 'Diff' })).toHaveAttribute('href', '/diff/pr-1')
  })

  it.each([
    ['Resolve in VS Code', startMerge],
    ['Conflicts resolved', resolveConflicts],
    ['Back to review', backToReview],
  ])('%s runs only its own action', async (name, mutation) => {
    const user = userEvent.setup()
    renderCard()
    await user.click(screen.getByRole('button', { name }))
    for (const other of [startMerge, resolveConflicts, backToReview, openEditor, approve, cancel, deleteTask, markPRClosed, idle]) {
      expect(other.mutate).toHaveBeenCalledTimes(other === mutation ? 1 : 0)
    }
  })

  it.each([
    ['Starting the merge...', startMerge],
    ['Finishing the merge...', resolveConflicts],
    ['Going back...', backToReview],
  ])('shows "%s" and blocks every button meanwhile', (pendingName, mutation) => {
    mutation.isPending = true
    renderCard()
    expect(screen.getByRole('button', { name: pendingName })).toBeInTheDocument()
    const buttons = screen.getAllByRole('button')
    expect(buttons).toHaveLength(3)
    for (const b of buttons) expect(b).toBeDisabled()
  })

  it('a standard task keeps its own actions', () => {
    renderWithProviders(<TaskActions task={createMockTask({ status: 'merge_conflicts' })} variant="compact" />)
    expect(names()).toEqual(['Abrir en VS Code', 'Ya resolvi los conflictos', 'Cancel'])
  })
})

describe('Labels while an action runs', () => {
  const standard = (status: TaskStatus) => createMockTask({ status, pr_url: 'https://github.com/o/r/pull/1' })
  const specPr = createMockChainTask({ kind: 'spec_pr', status: 'pr_created' })

  it.each([
    ['draft', standard('draft'), start, 'Starting...'],
    ['backlog', standard('backlog'), execute, 'Starting...'],
    ['changes_requested', standard('changes_requested'), execute, 'Resuming...'],
    ['failed', standard('failed'), retry, 'Retrying...'],
    ['review', standard('review'), markPRMerged, 'Marking as merged...'],
    ['pr_created', standard('pr_created'), markPRMerged, 'Marking as merged...'],
    ['pr_created (spec PR)', specPr, markPRMerged, 'Marking as merged...'],
    ['merge_conflicts, opening', standard('merge_conflicts'), openEditor, 'Opening VS Code...'],
    ['merge_conflicts, resolving', standard('merge_conflicts'), resolveConflicts, 'Finishing the merge...'],
  ])('%s', (_name, task, mutation, label) => {
    mutation.isPending = true
    renderWithProviders(<TaskActions task={task} variant="compact" />)
    mutation.isPending = false
    expect(screen.getByRole('button', { name: label })).toBeDisabled()
  })
})

describe('Mark as Done on a spec PR', () => {
  const renderCard = () =>
    renderWithProviders(
      <TaskActions task={createMockChainTask({ kind: 'spec_pr', status: 'awaiting_review' })} variant="compact" />,
    )

  const openDialog = async () => {
    const user = userEvent.setup()
    renderCard()
    await user.click(screen.getByRole('button', { name: 'Mark as Done' }))
    return { user, dialog: screen.getByRole('alertdialog', { name: 'Mark as done?' }) }
  }

  afterEach(() => {
    vi.clearAllMocks()
    markDone.isPending = false
    approve.isPending = false
  })

  it('is offered after Create PR', () => {
    renderCard()
    expect(names()).toEqual(['Open in VS Code', 'Create PR', 'Run checks again', 'Mark as Done'])
  })

  it.each([
    ['spec_pr', 'draft'],
    ['spec_pr', 'coding'],
    ['spec_pr', 'approved'],
    ['spec_pr', 'merge_conflicts'],
    ['spec_pr', 'pr_created'],
    ['spec_pr', 'done'],
    ['spec_task', 'awaiting_review'],
    ['spec_task', 'done'],
    ['standard', 'awaiting_review'],
    ['standard', 'review'],
    ['standard', 'pr_created'],
  ] as const)('is not offered on a %s in %s', (kind, status) => {
    const task = kind === 'standard' ? createMockTask({ status }) : createMockChainTask({ kind, status })
    renderWithProviders(<TaskActions task={task} variant="compact" />)
    expect(screen.queryByRole('button', { name: 'Mark as Done' })).not.toBeInTheDocument()
  })

  it('says what it does and does not do before anything is sent', async () => {
    const { dialog } = await openDialog()
    expect(dialog).toHaveAccessibleDescription(
      "This closes the spec without creating a PR. Nothing is merged or pushed: the spec branch stays as it is in your checkout, and merging it is up to you. This can't be undone here.",
    )
    expect(within(dialog).getByRole('button', { name: 'Mark as Done' })).toHaveAttribute('data-variant', 'default')
    expect(markDone.mutate).not.toHaveBeenCalled()
  })

  it('runs once when confirmed, and creates no PR', async () => {
    const { user, dialog } = await openDialog()
    await user.click(within(dialog).getByRole('button', { name: 'Mark as Done' }))
    expect(markDone.mutate).toHaveBeenCalledTimes(1)
    expect(approve.mutate).not.toHaveBeenCalled()
  })

  it('Keep in Review closes the dialog and sends nothing', async () => {
    const { user, dialog } = await openDialog()
    await user.click(within(dialog).getByRole('button', { name: 'Keep in Review' }))
    expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument()
    expect(markDone.mutate).not.toHaveBeenCalled()
  })

  it('shows it is running and blocks the other actions', () => {
    markDone.isPending = true
    renderCard()
    expect(names()).toEqual(['Open in VS Code', 'Create PR', 'Run checks again', 'Marking as done...'])
    for (const button of screen.getAllByRole('button')) expect(button).toBeDisabled()
  })

  it('is blocked while the PR is being created', () => {
    approve.isPending = true
    renderCard()
    expect(screen.getByRole('button', { name: 'Mark as Done' })).toBeDisabled()
  })
})

describe('Run checks again on a spec PR', () => {
  const renderCard = (overrides: Parameters<typeof createMockChainTask>[0] = {}) =>
    renderWithProviders(
      <TaskActions
        task={createMockChainTask({ kind: 'spec_pr', status: 'awaiting_review', ...overrides })}
        variant="compact"
      />,
    )

  afterEach(() => {
    vi.clearAllMocks()
    runChecks.isPending = false
    approve.isPending = false
  })

  it('runs once, at the first click and without touching the PR', async () => {
    const user = userEvent.setup()
    renderCard()
    const button = screen.getByRole('button', { name: 'Run checks again' })
    expect(button).toHaveAttribute('data-variant', 'outline')
    await user.click(button)
    expect(runChecks.mutate).toHaveBeenCalledTimes(1)
    expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument()
    for (const other of [approve, markDone, cancel]) expect(other.mutate).not.toHaveBeenCalled()
  })

  it('shows it is starting and blocks the other actions', () => {
    runChecks.isPending = true
    renderCard()
    expect(names()).toEqual(['Open in VS Code', 'Create PR', 'Starting the checks...', 'Mark as Done'])
    for (const button of screen.getAllByRole('button')) expect(button).toBeDisabled()
  })

  it('is blocked while the PR is being created', () => {
    approve.isPending = true
    renderCard()
    expect(screen.getByRole('button', { name: 'Run checks again' })).toBeDisabled()
  })

  it('does not block Create PR or ask anything more when the checks are out of date', async () => {
    const user = userEvent.setup()
    renderCard({
      commit_sha: 'bbb',
      verification: { result: 'done', tests: 'pass', notes: '', dirty_files: [], commit_sha: 'aaa' },
    })
    await user.click(screen.getByRole('button', { name: 'Create PR' }))
    expect(approve.mutate).toHaveBeenCalledTimes(1)
    expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument()
  })

  it.each([
    ['spec_pr', 'coding'],
    ['spec_pr', 'approved'],
    ['spec_pr', 'merge_conflicts'],
    ['spec_pr', 'pr_created'],
    ['spec_pr', 'done'],
    ['spec_task', 'done'],
    ['standard', 'awaiting_review'],
  ] as const)('is not offered on a %s in %s', (kind, status) => {
    const task = kind === 'standard' ? createMockTask({ status }) : createMockChainTask({ kind, status })
    renderWithProviders(<TaskActions task={task} variant="compact" />)
    expect(screen.queryByRole('button', { name: 'Run checks again' })).not.toBeInTheDocument()
  })
})

describe('Dialogs of the destructive actions', () => {
  afterEach(() => vi.clearAllMocks())

  it.each([
    [
      'Cancel',
      'coding',
      'Cancel Task',
      "This stops the task. The changes made so far stay in the task's own worktree, not in your checkout, until you delete the task. A canceled task has no Retry, but a message in its chat starts the agent again on those changes.",
      'Cancel Task',
      'Keep Task',
      cancel,
    ],
    [
      'Delete Task',
      'draft',
      'Delete Task',
      'Are you sure you want to delete this task? This action cannot be undone.',
      'Delete Task',
      'Cancel',
      deleteTask,
    ],
    [
      'Mark as Closed',
      'review',
      'Mark PR as closed?',
      'This only marks the task as canceled here. It does not close the PR: if it is still open on GitHub or GitLab, close it there.',
      'Mark as Closed',
      'Keep Task',
      markPRClosed,
    ],
  ] as const)('%s', async (name, status, title, description, confirm, dismiss, mutation) => {
    const user = userEvent.setup()
    renderWithProviders(<TaskActions task={createMockTask({ status })} variant="compact" />)
    await user.click(screen.getByRole('button', { name }))
    const dialog = screen.getByRole('alertdialog', { name: title })
    expect(dialog).toHaveAccessibleDescription(description)
    expect(names()).toEqual([dismiss, confirm])
    const confirmButton = within(dialog).getByRole('button', { name: confirm })
    expect(confirmButton).toHaveAttribute('data-variant', 'destructive')
    const destructive = [cancel, deleteTask, markPRClosed]
    for (const each of destructive) expect(each.mutate).not.toHaveBeenCalled()
    await user.click(confirmButton)
    for (const each of destructive) expect(each.mutate).toHaveBeenCalledTimes(each === mutation ? 1 : 0)
  })

  it.each([
    [
      'spec_task',
      'Cancel Task',
      'This stops the task, and the next tasks of its spec do not start. The commits already made stay on the spec branch. The unfinished changes of this task stay uncommitted in your checkout, and you can Retry from here.',
      'Cancel Task',
      'Keep Task',
    ],
    [
      'spec_pr',
      'Stop the agent?',
      'This stops what is running on this card (its checks or your change request), and the card goes back to review. The commits already made stay on the spec branch. Any unfinished changes stay uncommitted in your checkout.',
      'Stop Agent',
      'Keep Running',
    ],
  ] as const)('Cancel on a %s', async (kind, title, description, confirm, dismiss) => {
    const user = userEvent.setup()
    renderWithProviders(<TaskActions task={createMockChainTask({ kind, status: 'coding' })} variant="compact" />)
    await user.click(screen.getByRole('button', { name: 'Cancel' }))
    const dialog = screen.getByRole('alertdialog', { name: title })
    expect(dialog).toHaveAccessibleDescription(description)
    expect(names()).toEqual([dismiss, confirm])
    expect(cancel.mutate).not.toHaveBeenCalled()
    await user.click(within(dialog).getByRole('button', { name: confirm }))
    expect(cancel.mutate).toHaveBeenCalledTimes(1)
  })

  it('Mark as Closed on a spec_pr says that it closes the spec', async () => {
    const user = userEvent.setup()
    renderWithProviders(
      <TaskActions task={createMockChainTask({ kind: 'spec_pr', status: 'pr_created' })} variant="compact" />,
    )
    await user.click(screen.getByRole('button', { name: 'Mark as Closed' }))
    const dialog = screen.getByRole('alertdialog', { name: 'Mark PR as closed?' })
    expect(dialog).toHaveAccessibleDescription(
      "This cancels this card and closes its spec. It does not close the PR: if it is still open on GitHub or GitLab, close it there. The spec branch and its commits stay. This can't be undone here.",
    )
    expect(names()).toEqual(['Keep Task', 'Mark as Closed'])
    expect(markPRClosed.mutate).not.toHaveBeenCalled()
    await user.click(within(dialog).getByRole('button', { name: 'Mark as Closed' }))
    expect(markPRClosed.mutate).toHaveBeenCalledTimes(1)
  })
})
