import { describe, expect, it, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import { createMockChainTask, createMockSpec } from '@/test/fixtures'
import { renderWithProviders, screen, userEvent, waitFor } from '@/test/test-utils'
import { useTaskUIStore } from '@/features/tasks/stores/task-ui-store'
import type { Task } from '@/features/tasks/types'
import type { Spec } from '../../../types'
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
    expect(screen.getByText('tests broke')).toBeInTheDocument()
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

  it('retry with a dirty checkout shows the file box; other refusals toast', async () => {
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
    await waitFor(() => expect(toast.error).toHaveBeenCalledWith('Wrong branch'))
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

  it('words the dirty-checkout notice for a retry', async () => {
    mockTasks([t1(), t2({ status: 'failed' })])
    server.use(
      http.post('*/api/specs/spec-1/resume', () =>
        HttpResponse.json(
          { error: 'Conflict', message: 'dirty', code: 'DIRTY_TREE', details: [{ field: 'files', message: 'a.ts' }] },
          { status: 409 },
        ),
      ),
    )
    const user = userEvent.setup()
    renderWithProviders(<SentStage spec={chainSpec({ status: 'failed' })} />)
    await user.click(await screen.findByRole('button', { name: 'Retry' }))
    await user.click(screen.getAllByRole('button', { name: 'Retry' }).at(-1)!)
    expect(
      await screen.findByText('Your checkout has uncommitted changes. Commit or stash them, then retry.'),
    ).toBeInTheDocument()
  })
})
