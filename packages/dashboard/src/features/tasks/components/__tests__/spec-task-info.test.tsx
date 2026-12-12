import { describe, it, expect } from 'vitest'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import { createMockChainTask, createMockSpec, createMockTask } from '@/test/fixtures'
import { renderWithProviders, screen } from '@/test/test-utils'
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
})
