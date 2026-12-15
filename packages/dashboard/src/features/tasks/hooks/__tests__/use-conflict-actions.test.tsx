import { describe, it, expect, vi, beforeEach } from 'vitest'
import { delay, http, HttpResponse } from 'msw'
import { renderHook, waitFor, act } from '@testing-library/react'
import { QueryClientProvider } from '@tanstack/react-query'
import type { ReactNode } from 'react'
import { toast } from 'sonner'
import { server } from '@/test/msw-server'
import { createTestQueryClient } from '@/test/test-utils'
import { createMockChainTask } from '@/test/fixtures'
import { taskKeys } from '../query-keys'
import { useBackToReview } from '../use-back-to-review'
import { useMarkDone } from '../use-mark-done'
import { useOpenEditor } from '../use-open-editor'
import { useResolveConflicts } from '../use-resolve-conflicts'
import { useRunChecks } from '../use-run-checks'
import { useRunningActions } from '../use-running-actions'
import { useStartMerge } from '../use-start-merge'
import { useTask } from '../use-task'
import { useTaskActions } from '../use-task-actions'

vi.mock('sonner', () => ({
  toast: { success: vi.fn(), error: vi.fn(), info: vi.fn(), warning: vi.fn() },
}))
vi.mock('@tanstack/react-router', () => ({ useRouter: () => ({ navigate: vi.fn() }) }))

const PATH = 'C:\\work\\repo'

function setup<T>(useHook: () => T) {
  const client = createTestQueryClient()
  const invalidate = vi.spyOn(client, 'invalidateQueries')
  const wrapper = ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={client}>{children}</QueryClientProvider>
  )
  const invalidated = () => invalidate.mock.calls.map(([filters]) => filters?.queryKey)
  return { ...renderHook(useHook, { wrapper }), invalidated }
}

const answer = (action: string, body: Record<string, unknown>, status = 200) =>
  server.use(http.post(`*/api/tasks/t1/${action}`, () => HttpResponse.json(body, { status })))

const refusal = (code: string, message: string, files: string[] = []) => ({
  error: 'Conflict',
  message,
  code,
  details: files.map((file) => ({ field: 'files', message: file })),
})

const taskRefreshed = [taskKeys.detail('t1'), taskKeys.lists()]
const PR_URL = 'https://github.com/o/r/pull/1'
/** How long a toast that has to be read stays. */
const READING = { duration: 10_000 }

beforeEach(() => vi.clearAllMocks())

describe('useOpenEditor', () => {
  it('says VS Code opened and shows the folder', async () => {
    answer('open-editor', { opened: true, path: PATH })
    const { result } = setup(() => useOpenEditor('t1'))
    act(() => result.current.mutate())
    await waitFor(() => expect(toast.success).toHaveBeenCalledWith('VS Code opened', { description: PATH }))
  })

  it('shows why VS Code could not be opened', async () => {
    answer('open-editor', { error: 'Bad Request', message: 'The `code` command was not found.' }, 400)
    const { result } = setup(() => useOpenEditor('t1'))
    act(() => result.current.mutate())
    await waitFor(() =>
      expect(toast.error).toHaveBeenCalledWith('Could not open VS Code: The `code` command was not found.', READING),
    )
  })
})

describe('useStartMerge', () => {
  it('says the merge is in progress, shows the folder and refreshes the task', async () => {
    answer('start-merge', { opened: true, path: PATH, conflict_files: ['a.ts'] })
    const { result, invalidated } = setup(() => useStartMerge('t1'))
    act(() => result.current.mutate())
    await waitFor(() =>
      expect(toast.success).toHaveBeenCalledWith('VS Code opened', { description: `Merge in progress in ${PATH}` }),
    )
    // A refresh waits a moment for the other news of the same change
    await waitFor(() => expect(invalidated()).toEqual(expect.arrayContaining(taskRefreshed)))
  })

  it('warns when the merge started but VS Code did not open', async () => {
    answer('start-merge', { opened: false, path: PATH, conflict_files: ['a.ts'] })
    const { result } = setup(() => useStartMerge('t1'))
    act(() => result.current.mutate())
    await waitFor(() =>
      expect(toast.warning).toHaveBeenCalledWith('The merge started, but VS Code could not be opened', {
        description: `Open this folder yourself: ${PATH}`,
        duration: 10_000,
      }),
    )
    expect(toast.success).not.toHaveBeenCalled()
  })

  it('shows a refusal with the first five files and how many are left', async () => {
    const files = ['1.ts', '2.ts', '3.ts', '4.ts', '5.ts', '6.ts', '7.ts']
    answer('start-merge', refusal('IGNORED_FILES', 'The merge would overwrite ignored files.', files), 409)
    const { result } = setup(() => useStartMerge('t1'))
    act(() => result.current.mutate())
    await waitFor(() =>
      expect(toast.error).toHaveBeenCalledWith(
        'The merge would overwrite ignored files.',
        expect.objectContaining({ description: '1.ts\n2.ts\n3.ts\n4.ts\n5.ts\nand 2 more' }),
      ),
    )
  })

  it('names what failed when the error is not a refusal', async () => {
    answer('start-merge', { error: 'Internal Server Error', message: 'boom' }, 500)
    const { result } = setup(() => useStartMerge('t1'))
    act(() => result.current.mutate())
    await waitFor(() => expect(toast.error).toHaveBeenCalledWith('Failed to start the merge: boom', READING))
  })

  it('shows its warnings besides the result', async () => {
    const warnings = ['Could not get the latest main from origin, so the merge uses the one fetched before.']
    answer('start-merge', { opened: true, path: PATH, conflict_files: ['a.ts'], warnings })
    const { result } = setup(() => useStartMerge('t1'))
    act(() => result.current.mutate())
    await waitFor(() => expect(toast.warning).toHaveBeenCalledWith(warnings[0], READING))
    expect(toast.warning).toHaveBeenCalledTimes(1)
    expect(toast.success).toHaveBeenCalledTimes(1)
  })

  it('leaves it to the warnings to say why VS Code did not open', async () => {
    const warnings = ['The merge uses the main fetched before.', `VS Code did not open. Open ${PATH} yourself.`]
    answer('start-merge', { opened: false, path: PATH, conflict_files: ['a.ts'], warnings })
    const { result } = setup(() => useStartMerge('t1'))
    act(() => result.current.mutate())
    await waitFor(() => expect(toast.warning).toHaveBeenCalledWith(warnings[1], READING))
    expect(vi.mocked(toast.warning).mock.calls.map(([text]) => text)).toEqual(warnings)
    expect(toast.success).not.toHaveBeenCalled()
  })
})

describe('useRunningActions', () => {
  it('knows the actions of the task it is given, also when that changes', async () => {
    let finish = () => {}
    server.use(
      http.post('*/api/tasks/t1/start-merge', async () => {
        await new Promise<void>((resolve) => { finish = resolve })
        return HttpResponse.json({ opened: true, path: PATH, conflict_files: [] })
      }),
    )
    let shown = 't1'
    const { result, rerender } = setup(() => ({ start: useStartMerge('t1'), running: useRunningActions(shown) }))
    const running = () => [result.current.running.any, result.current.running.has('start_merge')]
    expect(running()).toEqual([false, false])
    act(() => result.current.start.mutate())
    await waitFor(() => expect(running()).toEqual([true, true]))
    expect(result.current.running.has('approve')).toBe(false)

    shown = 't2'
    rerender()
    expect(running()).toEqual([false, false])
    shown = 't1'
    rerender()
    expect(running()).toEqual([true, true])

    act(() => finish())
    await waitFor(() => expect(running()).toEqual([false, false]))
  })
})

describe('useBackToReview', () => {
  it('says the card is back in review and refreshes the task', async () => {
    answer('back-to-review', { status: 'awaiting_review' })
    const { result, invalidated } = setup(() => useBackToReview('t1'))
    act(() => result.current.mutate())
    await waitFor(() =>
      expect(toast.success).toHaveBeenCalledWith('Back in review. You can ask for changes in the chat.'),
    )
    // A refresh waits a moment for the other news of the same change
    await waitFor(() => expect(invalidated()).toEqual(expect.arrayContaining(taskRefreshed)))
  })

  it('shows the refusal while a merge is in progress', async () => {
    const message = 'A merge is in progress. Run `git merge --abort` first.'
    answer('back-to-review', refusal('MERGE_IN_PROGRESS', message), 409)
    const { result } = setup(() => useBackToReview('t1'))
    act(() => result.current.mutate())
    await waitFor(() =>
      expect(toast.error).toHaveBeenCalledWith(message, expect.objectContaining({ description: undefined })),
    )
  })
})

describe('useMarkDone', () => {
  it('says the card is done and refreshes the task', async () => {
    answer('mark-done', { status: 'done', message: 'Marked as done.' })
    const { result, invalidated } = setup(() => useMarkDone('t1'))
    act(() => result.current.mutate())
    await waitFor(() => expect(toast.success).toHaveBeenCalledWith('Marked as done'))
    // A refresh waits a moment for the other news of the same change
    await waitFor(() => expect(invalidated()).toEqual(expect.arrayContaining(taskRefreshed)))
  })

  it('shows the refusal when the card is no longer in review, and refreshes it', async () => {
    const message = 'This card is no longer awaiting review.'
    answer('mark-done', { error: 'Conflict', message }, 409)
    const { result, invalidated } = setup(() => useMarkDone('t1'))
    act(() => result.current.mutate())
    await waitFor(() => expect(toast.error).toHaveBeenCalledWith(message, expect.anything()))
    expect(toast.success).not.toHaveBeenCalled()
    // A refresh waits a moment for the other news of the same change
    await waitFor(() => expect(invalidated()).toEqual(expect.arrayContaining(taskRefreshed)))
  })

  it('names what failed when the error is not a refusal', async () => {
    answer('mark-done', { error: 'Internal Server Error', message: 'boom' }, 500)
    const { result } = setup(() => useMarkDone('t1'))
    act(() => result.current.mutate())
    await waitFor(() => expect(toast.error).toHaveBeenCalledWith('Failed to mark as done: boom', READING))
  })
})

describe('useRunChecks', () => {
  it('says the checks started and refreshes the task', async () => {
    answer('verify', { status: 'verification_started', message: 'Checks started.' })
    const { result, invalidated } = setup(() => useRunChecks('t1'))
    act(() => result.current.mutate())
    await waitFor(() => expect(toast.success).toHaveBeenCalledWith('Checks started'))
    // A refresh waits a moment for the other news of the same change
    await waitFor(() => expect(invalidated()).toEqual(expect.arrayContaining(taskRefreshed)))
  })

  it('shows the refusal with its files, and refreshes the task', async () => {
    const message = 'The checkout has uncommitted changes. Commit or stash them first.'
    answer('verify', refusal('DIRTY_TREE', message, ['a.ts']), 409)
    const { result, invalidated } = setup(() => useRunChecks('t1'))
    act(() => result.current.mutate())
    await waitFor(() =>
      expect(toast.error).toHaveBeenCalledWith(message, expect.objectContaining({ description: 'a.ts' })),
    )
    expect(toast.success).not.toHaveBeenCalled()
    // A refresh waits a moment for the other news of the same change
    await waitFor(() => expect(invalidated()).toEqual(expect.arrayContaining(taskRefreshed)))
  })

  it('names what failed when the error is not a refusal', async () => {
    answer('verify', { error: 'Internal Server Error', message: 'boom' }, 500)
    const { result } = setup(() => useRunChecks('t1'))
    act(() => result.current.mutate())
    await waitFor(() => expect(toast.error).toHaveBeenCalledWith('Failed to start the checks: boom', READING))
  })
})

describe('useResolveConflicts', () => {
  it('a spec PR says its pull request was created', async () => {
    answer('resolve-conflicts', { status: 'approved', pr_url: 'https://github.com/o/r/pull/1' })
    const { result, invalidated } = setup(() => useResolveConflicts('t1'))
    act(() => result.current.mutate())
    await waitFor(() =>
      expect(toast.success).toHaveBeenCalledWith('Pull request created', {
        description: 'https://github.com/o/r/pull/1',
      }),
    )
    // A refresh waits a moment for the other news of the same change
    await waitFor(() => expect(invalidated()).toEqual(expect.arrayContaining(taskRefreshed)))
  })

  it('warns when the base branch moved and has new conflicts', async () => {
    const message = 'main has new conflicts in 1 file.'
    answer('resolve-conflicts', { status: 'merge_conflicts', conflict_files: ['b.ts'], message })
    const { result } = setup(() => useResolveConflicts('t1'))
    act(() => result.current.mutate())
    await waitFor(() => expect(toast.warning).toHaveBeenCalledWith(message, { duration: 10_000 }))
    expect(toast.success).not.toHaveBeenCalled()
  })

  it('shows its warnings besides the result', async () => {
    answer('resolve-conflicts', { status: 'approved', pr_url: PR_URL, warnings: ['The check was skipped.', 'Two.'] })
    const { result } = setup(() => useResolveConflicts('t1'))
    act(() => result.current.mutate())
    await waitFor(() => expect(toast.warning).toHaveBeenCalledTimes(2))
    expect(toast.warning).toHaveBeenCalledWith('The check was skipped.', READING)
    expect(toast.warning).toHaveBeenCalledWith('Two.', READING)
    expect(toast.success).toHaveBeenCalledWith('Pull request created', { description: PR_URL })
  })

  it('a standard task still says its PR is being created', async () => {
    answer('resolve-conflicts', { status: 'resolving', message: 'Conflicts resolved, creating PR...' })
    const { result } = setup(() => useResolveConflicts('t1'))
    act(() => result.current.mutate())
    await waitFor(() => expect(toast.success).toHaveBeenCalledWith('Conflicts resolved, creating the PR...'))
  })

  it('shows a refusal with its files and refreshes the task', async () => {
    answer('resolve-conflicts', refusal('CONFLICTS_LEFT', 'Some files still have conflicts.', ['a.ts']), 409)
    const { result, invalidated } = setup(() => useResolveConflicts('t1'))
    act(() => result.current.mutate())
    await waitFor(() =>
      expect(toast.error).toHaveBeenCalledWith(
        'Some files still have conflicts.',
        expect.objectContaining({ description: 'a.ts' }),
      ),
    )
    // A refresh waits a moment for the other news of the same change
    await waitFor(() => expect(invalidated()).toEqual(expect.arrayContaining(taskRefreshed)))
  })

  it("shows the message of a 409 without a code, like a standard task's", async () => {
    answer('resolve-conflicts', { error: 'Conflicts left', files: ['a.ts', 'b.ts'] }, 409)
    const { result } = setup(() => useResolveConflicts('t1'))
    act(() => result.current.mutate())
    await waitFor(() => expect(toast.error).toHaveBeenCalledWith('Conflicts left', expect.anything()))
  })

  it('refreshes the task after any other failure too', async () => {
    answer('resolve-conflicts', { error: 'Internal Server Error', message: 'push failed' }, 500)
    const { result, invalidated } = setup(() => useResolveConflicts('t1'))
    act(() => result.current.mutate())
    await waitFor(() =>
      expect(toast.error).toHaveBeenCalledWith('Failed to resolve the conflicts: push failed', READING),
    )
    // A refresh waits a moment for the other news of the same change
    await waitFor(() => expect(invalidated()).toEqual(expect.arrayContaining(taskRefreshed)))
  })

  it('stays pending until the card is refreshed, so its old buttons cannot be clicked', async () => {
    let status: 'merge_conflicts' | 'pr_created' = 'merge_conflicts'
    server.use(
      http.get('*/api/tasks/t1', async () => {
        await delay(status === 'pr_created' ? 60 : 0)
        return HttpResponse.json(createMockChainTask({ id: 't1', kind: 'spec_pr', status }))
      }),
      http.post('*/api/tasks/t1/resolve-conflicts', () => {
        status = 'pr_created'
        return HttpResponse.json({ status: 'approved', pr_url: 'https://github.com/o/r/pull/1' })
      }),
    )
    const seen: string[] = []
    const { result } = setup(() => {
      const task = useTask('t1')
      const resolve = useResolveConflicts('t1')
      seen.push(`${task.data?.status}:${resolve.isPending}`)
      return { task, resolve }
    })
    await waitFor(() => expect(result.current.task.data?.status).toBe('merge_conflicts'))
    seen.length = 0
    act(() => result.current.resolve.mutate())
    await waitFor(() => expect(result.current.task.data?.status).toBe('pr_created'))
    await waitFor(() => expect(result.current.resolve.isPending).toBe(false))
    const firstPending = seen.indexOf('merge_conflicts:true')
    expect(firstPending).toBeGreaterThanOrEqual(0)
    expect(seen.slice(firstPending)).not.toContain('merge_conflicts:false')
  })
})

describe('approve', () => {
  it('keeps its success toasts', async () => {
    answer('approve', { status: 'approved', pr_url: 'https://github.com/o/r/pull/1' })
    const { result } = setup(() => useTaskActions('t1'))
    act(() => result.current.approve.mutate())
    await waitFor(() => expect(toast.success).toHaveBeenCalledWith('Task approved successfully'))
    expect(toast.info).toHaveBeenCalledWith('PR available at: https://github.com/o/r/pull/1')
  })

  it('a spec PR says its pull request was created, with its warnings', async () => {
    const warning = 'The check for conflicts with main was skipped.'
    answer('approve', { status: 'approved', pr_url: PR_URL, warnings: [warning] })
    const { result } = setup(() => useTaskActions('t1', 'spec_pr'))
    act(() => result.current.approve.mutate())
    await waitFor(() => expect(toast.success).toHaveBeenCalledWith('Pull request created', { description: PR_URL }))
    expect(toast.success).toHaveBeenCalledTimes(1)
    expect(toast.info).not.toHaveBeenCalled()
    expect(toast.warning).toHaveBeenCalledWith(warning, READING)
  })

  it('a spec PR names the PR when creating it fails without a refusal', async () => {
    answer('approve', { error: 'Internal Server Error', message: 'push failed' }, 500)
    const { result } = setup(() => useTaskActions('t1', 'spec_pr'))
    act(() => result.current.approve.mutate())
    await waitFor(() => expect(toast.error).toHaveBeenCalledWith('Failed to create the PR: push failed', READING))
  })

  it('warns instead of celebrating when the base branch conflicts', async () => {
    const message = 'main conflicts with this branch in 2 files.'
    answer('approve', { status: 'merge_conflicts', conflict_files: ['a.ts', 'b.ts'], message })
    const { result, invalidated } = setup(() => useTaskActions('t1'))
    act(() => result.current.approve.mutate())
    await waitFor(() => expect(toast.warning).toHaveBeenCalledWith(message, { duration: 10_000 }))
    expect(toast.success).not.toHaveBeenCalled()
    // A refresh waits a moment for the other news of the same change
    await waitFor(() => expect(invalidated()).toEqual(expect.arrayContaining(taskRefreshed)))
  })

  it('has its own words when the conflicts come without a message', async () => {
    answer('approve', { status: 'merge_conflicts', conflict_files: ['a.ts'] })
    const { result } = setup(() => useTaskActions('t1'))
    act(() => result.current.approve.mutate())
    await waitFor(() =>
      expect(toast.warning).toHaveBeenCalledWith('The base branch has conflicts. Resolve them to create the PR.', {
        duration: 10_000,
      }),
    )
  })

  it('shows a refusal with its files and refreshes the task', async () => {
    answer('approve', refusal('DIRTY_TREE', 'The checkout has uncommitted changes.', ['a.ts']), 409)
    const { result, invalidated } = setup(() => useTaskActions('t1'))
    act(() => result.current.approve.mutate())
    await waitFor(() =>
      expect(toast.error).toHaveBeenCalledWith(
        'The checkout has uncommitted changes.',
        expect.objectContaining({ description: 'a.ts' }),
      ),
    )
    // A refresh waits a moment for the other news of the same change
    await waitFor(() => expect(invalidated()).toEqual(expect.arrayContaining(taskRefreshed)))
  })

  it('keeps its message for any other failure and refreshes the task', async () => {
    answer('approve', { error: 'Internal Server Error', message: 'push failed' }, 500)
    const { result, invalidated } = setup(() => useTaskActions('t1'))
    act(() => result.current.approve.mutate())
    await waitFor(() => expect(toast.error).toHaveBeenCalledWith('Failed to create the PR: push failed', READING))
    // A refresh waits a moment for the other news of the same change
    await waitFor(() => expect(invalidated()).toEqual(expect.arrayContaining(taskRefreshed)))
  })
})
