import { describe, expect, it, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import { createMockChainTask, createMockSpec } from '@/test/fixtures'
import { renderWithProviders, screen, userEvent, waitFor, within } from '@/test/test-utils'
import { useTaskUIStore } from '@/features/tasks/stores/task-ui-store'
import type { Task } from '@/features/tasks/types'
import type { Spec } from '../../../types'
import { DirtyTreeBox } from '../dirty-tree-box'
import { SentStage } from '../sent-stage'

const { toast } = vi.hoisted(() => ({ toast: { error: vi.fn(), success: vi.fn() } }))
vi.mock('sonner', () => ({ toast }))

const chainSpec = (o: Partial<Spec> = {}) =>
  createMockSpec({ stage: 'sent', status: 'ready', branch_name: 'spec/notify-abcd1234', base_branch: 'main', ...o })

function mockTasks(tasks: Task[]) {
  server.use(http.get('*/api/tasks', () => HttpResponse.json(tasks)))
}

const t1 = (o: Partial<Task> = {}) =>
  createMockChainTask({ id: 'c1', title: 'Add model', spec_order: 1, status: 'done', commit_sha: 'abcdef1234567', ...o })
const t2 = (o: Partial<Task> = {}) =>
  createMockChainTask({ id: 'c2', title: 'Add UI', spec_order: 2, status: 'draft', ...o })

describe('SentStage chain view', () => {
  it('shows the header, one row per task and the progress count', async () => {
    mockTasks([t1(), t2({ extra_files: ['a.ts', 'b.ts'] })])
    renderWithProviders(<SentStage spec={chainSpec({ status: 'generating' })} />)

    expect(await screen.findByText('T001 · Add model')).toBeInTheDocument()
    expect(screen.getByText('T002 · Add UI')).toBeInTheDocument()
    expect(screen.getByText('spec/notify-abcd1234')).toBeInTheDocument()
    expect(screen.getByText('1 of 2 tasks done')).toBeInTheDocument()
    expect(screen.getByText('abcdef1')).toBeInTheDocument()
    expect(screen.getByText('Also changed: a.ts, b.ts')).toBeInTheDocument()
    expect(screen.getByText("Implementing in your checkout. Don't edit this repo until it finishes.")).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Retry' })).not.toBeInTheDocument()
  })

  it('opens the task drawer when a row is clicked', async () => {
    mockTasks([t1(), t2()])
    const user = userEvent.setup()
    renderWithProviders(<SentStage spec={chainSpec()} />)

    await user.click(await screen.findByText('T002 · Add UI'))
    expect(useTaskUIStore.getState().drawerTaskId).toBe('c2')
  })

  it('reports an inconsistent spec with no tasks', async () => {
    mockTasks([])
    renderWithProviders(<SentStage spec={chainSpec()} />)
    expect(await screen.findByText('Coding started for this spec, but its tasks are missing.')).toBeInTheDocument()
  })

  it('failed: names the failed task, shows its error and Retry sends the note and keep_changes', async () => {
    mockTasks([t1(), t2({ status: 'failed', error: 'tests broke' })])
    let body: unknown
    server.use(
      http.post('*/api/specs/spec-1/resume', async ({ request }) => {
        body = await request.json()
        return HttpResponse.json(chainSpec({ status: 'generating' }))
      }),
    )
    const user = userEvent.setup()
    renderWithProviders(<SentStage spec={chainSpec({ status: 'failed' })} />)

    expect(await screen.findByText('Task T002 failed')).toBeInTheDocument()
    expect(screen.getByRole('alert')).toHaveTextContent('tests broke')
    await user.click(screen.getByRole('button', { name: 'Retry' }))
    expect(await screen.findByRole('heading', { name: 'Retry T002' })).toBeInTheDocument()
    await user.type(screen.getByLabelText('Note for the agent (optional)'), 'use the helper')
    await user.click(screen.getByLabelText('Keep the current changes in my checkout'))
    expect(screen.getByText('Without it, your checkout must be clean.')).toBeInTheDocument()
    await user.click(screen.getAllByRole('button', { name: 'Retry' }).at(-1)!)

    await waitFor(() => expect(body).toEqual({ note: 'use the helper', keep_changes: true }))
  })

  it('failed with every task done and no PR card: says the final checks could not start', async () => {
    mockTasks([t1(), t2({ status: 'done', commit_sha: '1234567abcdef' })])
    renderWithProviders(<SentStage spec={chainSpec({ status: 'failed' })} />)

    expect(await screen.findByText('Final checks could not start')).toBeInTheDocument()
    expect(screen.queryByText(/Task T00\d failed/)).not.toBeInTheDocument()
    expect(screen.getByText('2 of 2 tasks done')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Retry' })).toBeInTheDocument()
  })

  it('retry with a dirty checkout shows the file box; any other refusal takes its place', async () => {
    mockTasks([t1(), t2({ status: 'failed' })])
    let code = 'DIRTY_TREE'
    server.use(
      http.post('*/api/specs/spec-1/resume', () =>
        code === 'DIRTY_TREE'
          ? HttpResponse.json(
              { error: 'Conflict', message: 'dirty', code, details: [{ field: 'files', message: 'src/a.ts' }] },
              { status: 409 },
            )
          : HttpResponse.json({ error: 'Conflict', message: 'Wrong branch', code }, { status: 409 }),
      ),
    )
    const user = userEvent.setup()
    renderWithProviders(<SentStage spec={chainSpec({ status: 'failed' })} />)

    await user.click(await screen.findByRole('button', { name: 'Retry' }))
    await user.click(screen.getAllByRole('button', { name: 'Retry' }).at(-1)!)
    expect(await screen.findByText('src/a.ts')).toBeInTheDocument()

    code = 'WRONG_BRANCH'
    await user.click(screen.getAllByRole('button', { name: 'Retry' }).at(-1)!)
    expect(await screen.findByText('Wrong branch')).toBeInTheDocument()
    expect(screen.queryByText('src/a.ts')).not.toBeInTheDocument()
  })

  it('cancelled: says where it stopped; Cancel remaining tasks confirms, then POSTs', async () => {
    mockTasks([t1(), t2({ status: 'canceled' })])
    let posted = false
    server.use(
      http.post('*/api/specs/spec-1/cancel-chain', () => {
        posted = true
        return HttpResponse.json(chainSpec({ stage: 'closed', status: 'cancelled' }))
      }),
    )
    const user = userEvent.setup()
    renderWithProviders(<SentStage spec={chainSpec({ status: 'cancelled' })} />)

    expect(await screen.findByText('Stopped at T002')).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Cancel remaining tasks' }))
    expect(screen.getByText('The commits already made stay on the branch; no PR is created.')).toBeInTheDocument()
    expect(posted).toBe(false)
    await user.click(screen.getByRole('button', { name: 'Keep' }))
    expect(posted).toBe(false)

    await user.click(screen.getByRole('button', { name: 'Cancel remaining tasks' }))
    const confirm = screen.getAllByRole('button', { name: 'Cancel remaining tasks' }).at(-1)!
    await user.click(confirm)
    await waitFor(() => expect(posted).toBe(true))
  })

  it('cancelled: does not look like a failure', async () => {
    mockTasks([t1(), t2({ status: 'canceled', error: 'Agent run canceled by user' })])
    renderWithProviders(<SentStage spec={chainSpec({ status: 'cancelled' })} />)

    const box = (await screen.findByText('Stopped at T002')).parentElement!
    expect(box).toHaveAttribute('role', 'status')
    expect(box.className).not.toMatch(/destructive/)
    expect(within(box).getByRole('button', { name: 'Retry' })).toBeInTheDocument()
  })

  it.each([
    ['canceled', 'Agent run canceled by user', 'Final checks were canceled'],
    ['canceled on a branch that moved', 'Agent run canceled by user The checkout moved.', 'Final checks were canceled'],
    ['blocked', 'No test command found', 'Final checks reported problems'],
  ])('says what happened to final checks that were %s', async (_name, notes, title) => {
    const verification = { result: 'blocked', tests: 'n/a', notes, dirty_files: [] }
    mockTasks([t1(), createMockChainTask({ id: 'pr1', kind: 'spec_pr', status: 'awaiting_review', verification })])
    renderWithProviders(<SentStage spec={chainSpec()} />)

    expect(await screen.findByText(/^Final checks/)).toHaveTextContent(title)
    expect(screen.getByText(notes)).toBeInTheDocument()
  })

  it('shows the Spec PR row, View PR and the verification warning', async () => {
    mockTasks([
      t1(),
      createMockChainTask({
        id: 'pr1',
        kind: 'spec_pr',
        title: 'PR',
        spec_order: 2,
        status: 'awaiting_review',
        pr_url: 'https://github.com/o/r/pull/9',
        verification: { result: 'done', tests: 'fail', notes: 'two tests red', dirty_files: ['x.ts'] },
      }),
    ])
    const user = userEvent.setup()
    renderWithProviders(<SentStage spec={chainSpec()} />)

    expect(await screen.findByRole('link', { name: /View PR/ })).toHaveAttribute('href', 'https://github.com/o/r/pull/9')
    expect(screen.getByText('Final checks reported problems')).toBeInTheDocument()
    expect(screen.getByText('two tests red')).toBeInTheDocument()
    expect(screen.getByText('x.ts')).toBeInTheDocument()
    await user.click(screen.getByText('Spec PR'))
    expect(useTaskUIStore.getState().drawerTaskId).toBe('pr1')
  })

  it('shows no warning when the checks are clean', async () => {
    mockTasks([
      t1(),
      createMockChainTask({
        id: 'pr1',
        kind: 'spec_pr',
        spec_order: 2,
        status: 'awaiting_review',
        verification: { result: 'done', tests: 'pass', notes: '', dirty_files: [] },
      }),
    ])
    renderWithProviders(<SentStage spec={chainSpec()} />)
    await screen.findByText('Spec PR')
    expect(screen.queryByText('Final checks reported problems')).not.toBeInTheDocument()
  })

  describe('checks that ran before the last commits', () => {
    const TITLE = 'Final checks are out of date'
    const HINT = 'To run them again, open the Spec PR card.'
    const renderPr = async (o: Partial<Task>, spec: Partial<Spec> = {}) => {
      mockTasks([
        t1(),
        createMockChainTask({ id: 'pr1', kind: 'spec_pr', status: 'awaiting_review', commit_sha: 'bbbbbbb2222', ...o }),
      ])
      renderWithProviders(<SentStage spec={chainSpec(spec)} />)
      await screen.findByText('Spec PR')
    }
    const passed = { result: 'done', tests: 'pass', notes: '', dirty_files: [], commit_sha: 'aaaaaaa1111' }

    it('say so even when they passed, with the old result as old', async () => {
      await renderPr({ verification: passed })
      const notice = screen.getByText(TITLE).parentElement!
      expect(notice).toHaveTextContent(`The checks ran on aaaaaaa, before the last commits. ${HINT}`)
      expect(notice).toHaveTextContent('Earlier result: done · Tests: pass')
    })

    it('are not reported as a problem of the last commits when they failed', async () => {
      await renderPr({ verification: { ...passed, tests: 'fail', notes: 'two tests red', commit_sha: undefined } })
      const notice = screen.getByText(TITLE).parentElement!
      expect(notice).toHaveTextContent('The checks ran before the last commits.')
      expect(notice).toHaveTextContent('Earlier result: done · Tests: fail')
      expect(notice).toHaveTextContent('two tests red')
      expect(screen.queryByText('Final checks reported problems')).not.toBeInTheDocument()
    })

    it.each([
      ['pr_created', 'pass'],
      ['done', 'pass'],
      ['done', 'fail'],
    ] as const)('are only a note on a card that is %s (tests: %s)', async (status, tests) => {
      await renderPr({ status, verification: { ...passed, tests } })
      expect(
        screen.getByText(`The checks ran on aaaaaaa, before the last commits. Earlier result: done · Tests: ${tests}`),
      ).toBeInTheDocument()
      expect(screen.queryByRole('alert')).not.toBeInTheDocument()
      expect(screen.queryByText(TITLE)).not.toBeInTheDocument()
      expect(screen.queryByText(new RegExp(HINT))).not.toBeInTheDocument()
    })

    it('are fine on the last commit', async () => {
      await renderPr({ verification: { ...passed, commit_sha: 'bbbbbbb2222' } })
      expect(screen.queryByText(TITLE)).not.toBeInTheDocument()
    })
  })

  it.each([
    ['the checks run', null, "Running the final checks in your checkout. Don't edit this repo until they finish."],
    [
      'the agent works on a change request',
      { result: 'done', tests: 'pass', notes: '', dirty_files: [] },
      "Implementing in your checkout. Don't edit this repo until it finishes.",
    ],
  ])('says what runs on the Spec PR card: %s', async (_name, verification, text) => {
    mockTasks([t1(), createMockChainTask({ id: 'pr1', kind: 'spec_pr', status: 'coding', verification })])
    renderWithProviders(<SentStage spec={chainSpec({ status: 'generating' })} />)
    expect(await screen.findByText(text)).toBeInTheDocument()
    expect(screen.getAllByRole('status')).toHaveLength(1)
  })

  it('closed specs say done or cancelled', async () => {
    mockTasks([t1()])
    const { unmount } = renderWithProviders(<SentStage spec={chainSpec({ stage: 'closed', status: 'ready' })} />)
    expect(await screen.findByText('This spec is done.')).toBeInTheDocument()
    unmount()
    renderWithProviders(<SentStage spec={chainSpec({ stage: 'closed', status: 'cancelled' })} />)
    expect(await screen.findByText('This spec was cancelled.')).toBeInTheDocument()
  })

  it('keeps the legacy view for a spec without a branch', () => {
    renderWithProviders(<SentStage spec={createMockSpec({ stage: 'sent', status: 'ready', task_id: 'task-9' })} />)
    expect(screen.getByText('A task was created from this spec.')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'View task' })).toBeInTheDocument()
  })
})

describe('RetryChainDialog state', () => {
  it('resets the note and the checkbox when closed and reopened', async () => {
    mockTasks([t1(), t2({ status: 'failed' })])
    const user = userEvent.setup()
    renderWithProviders(<SentStage spec={chainSpec({ status: 'failed' })} />)

    await user.click(await screen.findByRole('button', { name: 'Retry' }))
    await user.type(screen.getByLabelText('Note for the agent (optional)'), 'draft note')
    await user.click(screen.getByLabelText('Keep the current changes in my checkout'))
    await user.keyboard('{Escape}')
    await waitFor(() => expect(screen.queryByRole('heading', { name: 'Retry T002' })).not.toBeInTheDocument())

    await user.click(screen.getByRole('button', { name: 'Retry' }))
    expect(await screen.findByLabelText('Note for the agent (optional)')).toHaveValue('')
    expect(screen.getByLabelText('Keep the current changes in my checkout')).not.toBeChecked()
  })

  /** Opens the dialog and retries; the server answers `body` with `status`. */
  async function retryAnswered(body: Record<string, unknown>, status: number) {
    mockTasks([t1(), t2({ status: 'failed' })])
    server.use(http.post('*/api/specs/spec-1/resume', () => HttpResponse.json(body, { status })))
    const user = userEvent.setup()
    renderWithProviders(<SentStage spec={chainSpec({ status: 'failed' })} />)
    await user.click(await screen.findByRole('button', { name: 'Retry' }))
    const dialog = within(await screen.findByRole('dialog', { name: 'Retry T002' }))
    await user.click(dialog.getByRole('button', { name: 'Retry' }))
    return { user, dialog }
  }

  it('offers the three ways out of a dirty checkout', async () => {
    const details = [{ field: 'files', message: 'a.ts' }]
    const { dialog } = await retryAnswered({ error: 'Conflict', message: 'dirty', code: 'DIRTY_TREE', details }, 409)
    const notice = await dialog.findByRole('alert')
    expect(notice).toHaveTextContent(
      'Your checkout has uncommitted changes. Commit them (they stay in the spec branch), stash them, or tick "Keep the current changes in my checkout" above. Then retry.',
    )
    expect(within(notice).getByText('a.ts')).toBeInTheDocument()
    // The notice names this checkbox
    expect(dialog.getByRole('checkbox', { name: 'Keep the current changes in my checkout' })).toBeInTheDocument()
  })

  it.each([
    [409, 'WRONG_BRANCH', 'The checkout is on main. Switch to spec/notify first.'],
    [409, 'HEAD_MOVED', 'The spec branch no longer has the last commit (abc1234).'],
    [409, 'MERGE_IN_PROGRESS', 'A merge is in progress in the checkout.'],
    [409, undefined, 'Task T002 is already running.'],
    [400, undefined, 'The spec has no branch.'],
    [404, undefined, 'Spec not found'],
  ])('keeps a %s refusal (%s) in the dialog until the next try', async (status, code, message) => {
    toast.error.mockClear()
    const { user, dialog } = await retryAnswered({ error: 'Refused', message, code }, status)
    expect((await dialog.findByRole('alert')).textContent).toBe(message)
    expect(toast.error).not.toHaveBeenCalled()

    await user.keyboard('{Escape}')
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())
    await user.click(screen.getByRole('button', { name: 'Retry' }))
    expect(within(await screen.findByRole('dialog')).queryByRole('alert')).not.toBeInTheDocument()
  })

  it('says what to do about a missing checkout, which the server does not', async () => {
    toast.error.mockClear()
    const message = 'The repository has no local checkout'
    const { dialog } = await retryAnswered({ error: 'Bad Request', message }, 400)
    const [reason, help] = (await dialog.findByRole('alert')).querySelectorAll('p')
    expect(reason).toHaveTextContent(message)
    expect(help).toHaveTextContent(
      'Its folder was not found on this computer. If it was moved or renamed, put it back where it was, then retry.',
    )
    expect(toast.error).not.toHaveBeenCalled()
  })

  it('still toasts what is not a refusal', async () => {
    const { dialog } = await retryAnswered({ error: 'Internal Server Error', message: 'boom' }, 500)
    await waitFor(() => expect(toast.error).toHaveBeenCalledWith('boom'))
    expect(dialog.queryByRole('alert')).not.toBeInTheDocument()
  })
})

describe('DirtyTreeBox', () => {
  it('keeps its own words for Start coding', () => {
    renderWithProviders(<DirtyTreeBox files={['a.ts']} />)
    expect(screen.getByRole('alert')).toHaveTextContent(
      'Your checkout has uncommitted changes. Commit or stash them, then click Start coding again.',
    )
  })
})
