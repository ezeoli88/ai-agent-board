import { describe, expect, it, vi, beforeEach } from 'vitest'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import { createMockChainTask, createMockSpec, createMockTask } from '@/test/fixtures'
import { renderWithProviders, screen } from '@/test/test-utils'
import type { TaskStatus } from '@/features/tasks/types'
import { BoardCard } from '../board-card'

const { draggableOptions } = vi.hoisted(() => ({ draggableOptions: { current: null as null | { disabled?: boolean } } }))

vi.mock('@dnd-kit/core', () => ({
  useDraggable: (options: { disabled?: boolean }) => {
    draggableOptions.current = options
    return { attributes: {}, listeners: {}, setNodeRef: () => {}, isDragging: false }
  },
}))

function mockSpecs(title = 'Notifications', total = 3) {
  const generated = Array.from({ length: total }, (_, i) => ({ id: `g${i}` }))
  server.use(
    http.get('*/api/specs', () =>
      HttpResponse.json([createMockSpec({ id: 'spec-1', title, generated_tasks: generated as never })]),
    ),
  )
}

describe('BoardCard spec kinds', () => {
  beforeEach(() => {
    draggableOptions.current = null
  })

  it('shows the spec title and order/total on a spec task', async () => {
    mockSpecs('Notifications', 3)
    renderWithProviders(<BoardCard task={createMockChainTask({ spec_order: 2, status: 'draft' })} />)
    expect(await screen.findByText('Notifications · 2/3')).toBeInTheDocument()
  })

  it('truncates a long spec title to 24 characters', async () => {
    mockSpecs('A very long specification title that overflows', 2)
    renderWithProviders(<BoardCard task={createMockChainTask({ spec_order: 1 })} />)
    expect(await screen.findByText('A very long specifica... · 1/2')).toBeInTheDocument()
  })

  it('shows the short commit sha when a spec task is done', async () => {
    mockSpecs()
    renderWithProviders(
      <BoardCard task={createMockChainTask({ status: 'done', commit_sha: 'abcdef1234567' })} />,
    )
    expect(await screen.findByText('abcdef1')).toBeInTheDocument()
  })

  it('does not show a sha for a spec task that is not done', async () => {
    mockSpecs()
    renderWithProviders(
      <BoardCard task={createMockChainTask({ status: 'coding', commit_sha: 'abcdef1234567' })} />,
    )
    await screen.findByText(/Notifications/)
    expect(screen.queryByText('abcdef1')).not.toBeInTheDocument()
  })

  it('shows a Spec PR tag on the PR card', () => {
    renderWithProviders(<BoardCard task={createMockChainTask({ kind: 'spec_pr', status: 'awaiting_review' })} />)
    expect(screen.getByText('Spec PR')).toBeInTheDocument()
    expect(screen.queryByText('Checks failed')).not.toBeInTheDocument()
  })

  it('shows Checks failed when the verification is not clean', () => {
    renderWithProviders(
      <BoardCard
        task={createMockChainTask({
          kind: 'spec_pr',
          status: 'awaiting_review',
          verification: { result: 'done', tests: 'fail', notes: '', dirty_files: [] },
        })}
      />,
    )
    expect(screen.getByText('Checks failed')).toBeInTheDocument()
  })

  it.each([
    ['canceled', 'Agent run canceled by user', 'Checks canceled', 'Checks failed', false],
    ['blocked', 'No database.', 'Checks failed', 'Checks canceled', true],
  ])('shows checks that were %s, in red only for a problem', (_name, notes, shown, hidden, isRed) => {
    renderWithProviders(
      <BoardCard
        task={createMockChainTask({
          kind: 'spec_pr',
          status: 'awaiting_review',
          verification: { result: 'blocked', tests: 'n/a', notes, dirty_files: [] },
        })}
      />,
    )
    expect(/destructive/.test(screen.getByText(shown).className)).toBe(isRed)
    expect(screen.queryByText(hidden)).not.toBeInTheDocument()
  })

  it('does not flag a clean verification', () => {
    renderWithProviders(
      <BoardCard
        task={createMockChainTask({
          kind: 'spec_pr',
          status: 'awaiting_review',
          verification: { result: 'done', tests: 'pass', notes: '', dirty_files: [] },
        })}
      />,
    )
    expect(screen.queryByText('Checks failed')).not.toBeInTheDocument()
  })

  describe('checks that ran before the last commits', () => {
    const renderCard = (tests: string, checked: string | undefined, status: TaskStatus = 'awaiting_review') =>
      renderWithProviders(
        <BoardCard
          task={createMockChainTask({
            kind: 'spec_pr',
            status,
            commit_sha: 'bbb',
            verification: { result: 'done', tests, notes: '', dirty_files: [], commit_sha: checked },
          })}
        />,
      )

    it.each([
      ['passed', 'pass', 'aaa'],
      ['failed', 'fail', 'aaa'],
      ['passed on an unknown commit', 'pass', undefined],
    ])('say so, not their result, when they %s', (_name, tests, checked) => {
      renderCard(tests, checked)
      expect(screen.getByText('Checks out of date')).toBeInTheDocument()
      expect(screen.queryByText('Checks failed')).not.toBeInTheDocument()
    })

    it.each<TaskStatus>(['coding', 'approved', 'merge_conflicts', 'pr_created', 'done', 'canceled'])(
      'have no tag on a %s card, where they cannot run again',
      (status) => {
        renderCard('fail', 'aaa', status)
        expect(screen.getByText('Spec PR')).toBeInTheDocument()
        expect(screen.queryByText(/^Checks/)).not.toBeInTheDocument()
      },
    )

    it('are up to date on the last commit', () => {
      renderCard('fail', 'bbb')
      expect(screen.getByText('Checks failed')).toBeInTheDocument()
      expect(screen.queryByText('Checks out of date')).not.toBeInTheDocument()
    })
  })

  it('keeps a standard draft card draggable', () => {
    renderWithProviders(<BoardCard task={createMockTask({ status: 'draft' })} />)
    expect(draggableOptions.current?.disabled).toBe(false)
    expect(screen.getByRole('button').className).toContain('cursor-grab')
  })

  it('disables drag for a draft spec task', () => {
    mockSpecs()
    renderWithProviders(<BoardCard task={createMockChainTask({ status: 'draft' })} />)
    expect(draggableOptions.current?.disabled).toBe(true)
    expect(screen.getByRole('button').className).not.toContain('cursor-grab')
  })

  it('disables drag for a draft spec PR card', () => {
    renderWithProviders(<BoardCard task={createMockChainTask({ kind: 'spec_pr', status: 'draft' })} />)
    expect(draggableOptions.current?.disabled).toBe(true)
  })
})
