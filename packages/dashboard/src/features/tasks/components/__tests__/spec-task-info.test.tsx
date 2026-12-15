import { describe, it, expect } from 'vitest'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import { createMockChainTask, createMockSpec, createMockTask } from '@/test/fixtures'
import { renderWithProviders, screen, within } from '@/test/test-utils'
import type { SpecPrVerification } from '@dash-agent/shared'
import type { Task } from '../../types'
import { SpecTaskInfo } from '../spec-task-info'

function mockSpec(overrides = {}) {
  server.use(
    http.get('*/api/specs', () =>
      HttpResponse.json([
        createMockSpec({
          id: 'spec-1',
          branch_name: 'spec/notify-abcd1234',
          generated_tasks: [{ id: 'a' }, { id: 'b' }, { id: 'c' }] as never,
          ...overrides,
        }),
      ]),
    ),
  )
}

describe('SpecTaskInfo', () => {
  it('renders nothing for a standard task', () => {
    const { container } = renderWithProviders(<SpecTaskInfo task={createMockTask()} />)
    expect(container).toBeEmptyDOMElement()
  })

  it('shows the commit, touches and extra files of a spec task', () => {
    renderWithProviders(
      <SpecTaskInfo
        task={createMockChainTask({
          status: 'done',
          spec_order: 1,
          commit_sha: 'abcdef1234567',
          touches: ['src/a.ts', 'src/b.ts'],
          extra_files: ['README.md'],
        })}
      />,
    )
    expect(screen.getByText('abcdef1')).toBeInTheDocument()
    expect(screen.getByText('src/a.ts')).toBeInTheDocument()
    expect(screen.getByText('src/b.ts')).toBeInTheDocument()
    expect(screen.getByText('Also changed: README.md')).toBeInTheDocument()
  })

  it('omits the commit and extra files when there are none', () => {
    renderWithProviders(<SpecTaskInfo task={createMockChainTask({ status: 'coding', touches: ['x.ts'] })} />)
    expect(screen.queryByText(/Also changed/)).not.toBeInTheDocument()
    expect(screen.queryByText(/Commit/)).not.toBeInTheDocument()
  })

  it('shows the branch, task count and verification on the PR card', async () => {
    mockSpec()
    renderWithProviders(
      <SpecTaskInfo
        task={createMockChainTask({
          kind: 'spec_pr',
          status: 'awaiting_review',
          verification: { result: 'done', tests: 'fail', notes: 'Two tests broke', dirty_files: ['x.ts'] },
        })}
      />,
    )
    expect(await screen.findByText('Branch spec/notify-abcd1234 · 3 tasks')).toBeInTheDocument()
    expect(screen.getByText('Two tests broke')).toBeInTheDocument()
    expect(screen.getByText(/Tests: fail/)).toBeInTheDocument()
    expect(screen.getByText('x.ts')).toBeInTheDocument()
  })

  describe('the checks of a spec PR', () => {
    const section = () => screen.getByRole('region', { name: 'Verification' })
    const RUN_AGAIN = 'Click Run checks again to check the branch as it is now.'
    const renderCard = (card: Partial<Task>, verification: Partial<SpecPrVerification> = {}) => {
      mockSpec()
      renderWithProviders(
        <SpecTaskInfo
          task={createMockChainTask({
            kind: 'spec_pr',
            status: 'awaiting_review',
            verification: { result: 'done', tests: 'pass', notes: 'All green', dirty_files: [], ...verification },
            ...card,
          })}
        />,
      )
    }

    it.each([
      ['on the last commit', { commit_sha: 'bbbbbbb2222' }, { commit_sha: 'bbbbbbb2222' }],
      ['on a card without commits of its own', { commit_sha: null }, {}],
    ])('show their result when they ran %s', (_name, card, verification) => {
      renderCard(card, verification)
      expect(section()).toHaveTextContent('Verification: done · Tests: pass')
      expect(section()).not.toHaveTextContent(/out of date|Earlier result|Run checks again/)
    })

    it('are out of date after newer commits: the old result shows only as old', () => {
      renderCard({ commit_sha: 'bbbbbbb2222' }, { commit_sha: 'aaaaaaa1111', dirty_files: ['x.ts'] })
      const [title, , result] = section().querySelectorAll('p')
      expect(title).toHaveTextContent('Checks out of date')
      expect(section()).toHaveTextContent(`The checks ran on aaaaaaa, before the last commits. ${RUN_AGAIN}`)
      expect(result).toHaveTextContent('Earlier result: done · Tests: pass')
      expect(section()).not.toHaveTextContent('Verification: done')
      expect(within(section()).getByText('All green')).toBeInTheDocument()
      expect(within(section()).getByText('x.ts')).toBeInTheDocument()
    })

    it('are out of date too when their commit was never recorded', () => {
      renderCard({ commit_sha: 'bbbbbbb2222' })
      expect(section()).toHaveTextContent(`The checks ran before the last commits. ${RUN_AGAIN}`)
    })

    it.each(['coding', 'approved', 'merge_conflicts', 'pr_created', 'done', 'canceled'] as const)(
      'only say which commit they ran on when the card is %s, where they cannot run again',
      (status) => {
        renderCard({ status, commit_sha: 'bbbbbbb2222' }, { commit_sha: 'aaaaaaa1111' })
        expect([...section().querySelectorAll('p')].map((p) => p.textContent)).toEqual([
          'The checks ran on aaaaaaa, before the last commits.',
          'Earlier result: done · Tests: pass',
          'All green',
        ])
        expect(section()).not.toHaveClass('border-amber-500/40')
      },
    )

    it('say that the user canceled them, not that they were blocked', () => {
      const notes = 'Agent run canceled by user'
      renderCard({}, { result: 'blocked', tests: 'n/a', notes })
      expect([...section().querySelectorAll('p')].map((p) => p.textContent)).toEqual(['Verification: canceled', notes])
    })

    it('say that they were blocked when the agent could not run them', () => {
      renderCard({}, { result: 'blocked', tests: 'n/a', notes: 'No database.' })
      expect(section()).toHaveTextContent('Verification: blocked · Tests: n/a')
    })

    it('say that they are running while there is no result', () => {
      renderCard({ status: 'coding', verification: null })
      expect(screen.getByRole('status')).toHaveTextContent('Running the checks...')
      expect(screen.queryByRole('region', { name: 'Verification' })).not.toBeInTheDocument()
    })

    it('do not say that they are running during a change request', () => {
      renderCard({ status: 'coding' })
      expect(screen.queryByText('Running the checks...')).not.toBeInTheDocument()
    })
  })

  describe('a spec PR in merge_conflicts', () => {
    const conflicted = (overrides = {}) =>
      createMockChainTask({
        kind: 'spec_pr',
        status: 'merge_conflicts',
        target_branch: 'develop',
        conflict_files: JSON.stringify(['src/a.ts', 'docs/año nuevo.md']),
        ...overrides,
      })

    it('lists the files that conflict with the base branch', () => {
      mockSpec()
      renderWithProviders(<SpecTaskInfo task={conflicted()} />)
      const section = screen.getByRole('region', { name: 'Conflicts with develop' })
      const files = within(within(section).getByRole('list', { name: 'Files with conflicts' })).getAllByRole('listitem')
      expect(files.map((f) => f.textContent)).toEqual(['src/a.ts', 'docs/año nuevo.md'])
    })

    it('says what each step does and how to give the merge up', () => {
      mockSpec()
      renderWithProviders(<SpecTaskInfo task={conflicted()} />)
      const text = screen.getByRole('region', { name: 'Conflicts with develop' }).textContent
      expect(text).toContain('Resolve in VS Code starts merging develop in your checkout and opens it.')
      expect(text).toContain(
        'Fix the files and save them. Stage the ones that are binary or deleted on one side, and any other file you change. You can also commit the merge in VS Code.',
      )
      expect(text).toContain('Conflicts resolved commits the merge and creates the PR.')
      expect(text).toContain('To ask for changes in the chat instead, click Back to review before starting the merge.')
      expect(text).toContain(
        'Once started, your checkout stays in the middle of it until step 3: to give it up, run git merge --abort there, then click Back to review.',
      )
    })

    it('says what happened under the title, line by line', () => {
      mockSpec()
      const error = 'The merge could not be committed. Reason: lint failed\n  a.ts:1 error\n  b.ts:2 error'
      renderWithProviders(<SpecTaskInfo task={conflicted({ error })} />)
      const section = screen.getByRole('region', { name: 'Conflicts with develop' })
      const reason = within(section).getByText(/The merge could not be committed/)
      expect(reason.textContent).toBe(error)
      expect(reason).toHaveClass('whitespace-pre-wrap', 'break-words')
      expect(within(section).getByRole('heading').nextElementSibling).toBe(reason)
    })

    it.each([null, 'not json', '[]'])('still explains the steps when the files are %j', (conflict_files) => {
      mockSpec()
      renderWithProviders(<SpecTaskInfo task={conflicted({ conflict_files })} />)
      expect(screen.getByText(/starts merging develop/)).toBeInTheDocument()
      expect(screen.queryByRole('list', { name: 'Files with conflicts' })).not.toBeInTheDocument()
    })

    it.each([
      ['in another status, even with leftover files', { status: 'awaiting_review' }],
      ['while the PR is being created', { status: 'approved', conflict_files: null }],
    ])('shows no conflicts section %s', (_name, overrides) => {
      mockSpec()
      renderWithProviders(<SpecTaskInfo task={conflicted(overrides)} />)
      expect(screen.queryByRole('region', { name: /Conflicts with/ })).not.toBeInTheDocument()
    })

    it('keeps the conflicts section while the server works on the merge', () => {
      mockSpec()
      renderWithProviders(<SpecTaskInfo task={conflicted({ status: 'approved' })} />)
      const section = screen.getByRole('region', { name: 'Conflicts with develop' })
      expect(within(section).getByText('src/a.ts')).toBeInTheDocument()
    })
  })

  describe('the error of a spec PR', () => {
    const failure = () => screen.queryByRole('region', { name: 'Last action did not finish' })
    const error = 'Creating the PR was interrupted by a server restart.\nCheck the repository.'

    it('shows while the card awaits review', () => {
      mockSpec()
      renderWithProviders(
        <SpecTaskInfo task={createMockChainTask({ kind: 'spec_pr', status: 'awaiting_review', error })} />,
      )
      const reason = within(failure()!).getByText(/interrupted by a server restart/)
      expect(reason.textContent).toBe(error)
      expect(reason).toHaveClass('whitespace-pre-wrap', 'break-words')
      expect(failure()).toHaveClass('border-red-500/40')
    })

    it('says that a change request was canceled, without the red of a failure', () => {
      mockSpec()
      const canceled = 'Agent run canceled by user'
      renderWithProviders(
        <SpecTaskInfo task={createMockChainTask({ kind: 'spec_pr', status: 'awaiting_review', error: canceled })} />,
      )
      const section = screen.getByRole('region', { name: 'Last action was canceled' })
      expect(section).toHaveTextContent(canceled)
      expect(section).not.toHaveClass('border-red-500/40')
      expect(failure()).not.toBeInTheDocument()
    })

    it.each([
      ['there is none', { status: 'awaiting_review', error: null }],
      ['the conflicts section has it', { status: 'merge_conflicts', error }],
      ['the chat has it', { status: 'canceled', error }],
    ] as const)('does not show when %s', (_name, overrides) => {
      mockSpec()
      renderWithProviders(<SpecTaskInfo task={createMockChainTask({ kind: 'spec_pr', ...overrides })} />)
      expect(failure()).not.toBeInTheDocument()
    })
  })
})
