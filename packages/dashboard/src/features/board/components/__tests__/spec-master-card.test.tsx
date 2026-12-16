import { describe, expect, it, beforeEach } from 'vitest'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import { createMockChainTask, createMockSpec } from '@/test/fixtures'
import { renderWithProviders, screen, userEvent } from '@/test/test-utils'
import { useTaskUIStore } from '@/features/tasks/stores/task-ui-store'
import { SpecMasterCard } from '../spec-master-card'

function mockSpec() {
  server.use(
    http.get('*/api/specs', () =>
      HttpResponse.json([
        createMockSpec({
          id: 'spec-1',
          title: 'Migrar a Python',
          branch_name: 'spec/migrar-a-python',
          base_branch: 'main',
          generated_tasks: [{ id: 'g1' }, { id: 'g2' }] as never,
        }),
      ]),
    ),
  )
}

describe('SpecMasterCard', () => {
  beforeEach(() => {
    useTaskUIStore.getState().closeDrawer()
  })

  it('starts with its commits collapsed by default and expands on click without opening the drawer', async () => {
    mockSpec()
    const user = userEvent.setup()
    const pr = createMockChainTask({
      id: 'pr-1',
      kind: 'spec_pr',
      status: 'awaiting_review',
      title: 'Migrar a Python',
      branch_name: 'spec/migrar-a-python',
      target_branch: 'main',
      verification: { result: 'done', tests: 'pass', notes: '', dirty_files: [] },
    })
    const steps = [
      createMockChainTask({ id: 't-1', spec_order: 1, title: 'Paso uno', status: 'done', commit_sha: '111aaaa' }),
      createMockChainTask({ id: 't-2', spec_order: 2, title: 'Paso dos', status: 'done', commit_sha: '222bbbb' }),
    ]

    renderWithProviders(<SpecMasterCard task={pr} specTasks={steps} />)

    expect(await screen.findByText('spec/migrar-a-python')).toBeInTheDocument()
    expect(screen.getByText('2/2 commits')).toBeInTheDocument()
    expect(screen.getByText('Checks OK')).toBeInTheDocument()

    // Collapsed by default
    expect(screen.queryByText('Paso uno')).not.toBeInTheDocument()

    await user.click(screen.getByRole('button', { name: /Ver 2 commits/i }))

    expect(screen.getByText('Paso uno')).toBeInTheDocument()
    expect(screen.getByText('111aaaa')).toBeInTheDocument()
    expect(screen.getByText('Paso dos')).toBeInTheDocument()
    expect(useTaskUIStore.getState().drawerTaskId).toBeNull()

    // Clicking a committed row opens that commit's task drawer
    await user.click(screen.getByRole('button', { name: /Paso dos/i }))
    expect(useTaskUIStore.getState().drawerTaskId).toBe('t-2')
  })

  it('shows adversarial review findings badge when review completed with open issues', () => {
    mockSpec()
    const pr = createMockChainTask({
      id: 'pr-2',
      kind: 'spec_pr',
      status: 'awaiting_review',
      adversarial_review: {
        status: 'completed',
        summary: 'Found issues',
        findings: [
          {
            id: 'F001',
            severity: 'blocker',
            title: 'Leak',
            file: 'runner.py',
            line: 10,
            detail: 'Orphaned child',
            suggestion: 'Kill tree',
            resolved: false,
          },
          {
            id: 'F002',
            severity: 'nit',
            title: 'Dead file',
            file: 'old.json',
            line: null,
            detail: 'Unused',
            suggestion: 'Delete',
            resolved: false,
          },
        ],
      },
    })

    renderWithProviders(<SpecMasterCard task={pr} specTasks={[]} />)
    expect(screen.getByText('1 hallazgo AI')).toBeInTheDocument()
  })

  it('shows AI Review badge instead of Coding while adversarial review is running', () => {
    mockSpec()
    const pr = createMockChainTask({
      id: 'pr-3',
      kind: 'spec_pr',
      status: 'coding',
      verification: { result: 'done', tests: 'pass', notes: '', dirty_files: [] },
      adversarial_review: {
        status: 'running',
        summary: '',
        findings: [],
        agent_type: 'codex',
      },
    })

    renderWithProviders(<SpecMasterCard task={pr} specTasks={[]} />)
    expect(screen.getByText('AI Review')).toBeInTheDocument()
    expect(screen.queryByText('Coding')).not.toBeInTheDocument()
  })
})
