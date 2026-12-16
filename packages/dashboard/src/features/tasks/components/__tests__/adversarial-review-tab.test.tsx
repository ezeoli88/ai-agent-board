import { describe, expect, it, vi, beforeAll, beforeEach } from 'vitest'
import { http, HttpResponse } from 'msw'
import type { DetectedAgent } from '@dash-agent/shared'
import { server } from '@/test/msw-server'
import { installRadixSelectPolyfills } from '@/test/radix-select-polyfills'
import { createMockChainTask } from '@/test/fixtures'
import { renderWithProviders, screen, userEvent, waitFor } from '@/test/test-utils'
import { AdversarialReviewTab } from '../adversarial-review-tab'

vi.mock('sonner', () => ({ toast: { success: vi.fn(), error: vi.fn(), info: vi.fn(), warning: vi.fn() } }))
vi.mock('@tanstack/react-router', () => ({
  useRouter: () => ({ navigate: vi.fn() }),
}))

const AGENTS: DetectedAgent[] = [
  {
    id: 'claude-code',
    name: 'Claude Code',
    installed: true,
    version: '1.0.0',
    authenticated: true,
    models: [
      {
        id: 'claude-sonnet-4-5',
        name: 'Claude Sonnet 4.5',
        effort_levels: ['low', 'medium', 'high'],
        default_effort: 'medium',
      },
    ],
  },
  {
    id: 'codex',
    name: 'Codex',
    installed: true,
    version: '1.0.0',
    authenticated: true,
    models: [
      {
        id: 'gpt-5-codex',
        name: 'GPT-5 Codex',
        effort_levels: ['low', 'medium', 'high'],
        default_effort: 'medium',
      },
      { id: 'gpt-5-mini', name: 'GPT-5 Mini' },
    ],
  },
  {
    id: 'minimax',
    name: 'MiniMax',
    installed: true,
    version: null,
    authenticated: true,
    models: [{ id: 'MiniMax-M2', name: 'MiniMax M2' }],
  },
]

describe('AdversarialReviewTab', () => {
  beforeAll(() => {
    installRadixSelectPolyfills()
  })

  beforeEach(() => {
    vi.clearAllMocks()
    server.use(http.get('*/api/setup/agents', () => HttpResponse.json({ agents: AGENTS })))
  })

  it('lets the user choose provider, model and effort and hides MiniMax', async () => {
    const user = userEvent.setup()
    let capturedBody: Record<string, unknown> | null = null
    server.use(
      http.post('*/api/tasks/pr-1/adversarial-review', async ({ request }) => {
        capturedBody = (await request.json()) as Record<string, unknown>
        return HttpResponse.json({ status: 'review_started', message: 'Started' })
      }),
    )

    const task = createMockChainTask({
      id: 'pr-1',
      kind: 'spec_pr',
      status: 'awaiting_review',
      agent_type: 'claude-code',
      agent_model: 'claude-sonnet-4-5',
    })

    renderWithProviders(<AdversarialReviewTab task={task} onSwitchToChat={vi.fn()} />)

    const agentTrigger = await screen.findByLabelText('Agent')
    await user.click(agentTrigger)
    expect(screen.queryByRole('option', { name: /MiniMax/i })).not.toBeInTheDocument()
    await user.click(screen.getByRole('option', { name: 'Codex' }))

    const effortTrigger = await screen.findByLabelText('Effort')
    await user.click(effortTrigger)
    await user.click(screen.getByRole('option', { name: 'High' }))

    await user.click(screen.getByRole('button', { name: /Ejecutar revisión/i }))

    await waitFor(() =>
      expect(capturedBody).toEqual({
        agent_type: 'codex',
        agent_model: 'gpt-5-codex',
        agent_effort: 'high',
      }),
    )
  })

  it('sends selected blockers/warnings as a change request and toggles resolved state', async () => {
    const user = userEvent.setup()
    const onSwitchToChat = vi.fn()
    let sentMessage = ''
    let patchedBody: Record<string, unknown> | null = null

    server.use(
      http.post('*/api/tasks/pr-2/feedback', async ({ request }) => {
        const body = (await request.json()) as { message: string }
        sentMessage = body.message
        return HttpResponse.json({ status: 'ok' })
      }),
      http.patch('*/api/tasks/pr-2/adversarial-review', async ({ request }) => {
        patchedBody = (await request.json()) as Record<string, unknown>
        return HttpResponse.json(createMockChainTask({ id: 'pr-2', kind: 'spec_pr', status: 'awaiting_review' }))
      }),
    )

    const task = createMockChainTask({
      id: 'pr-2',
      kind: 'spec_pr',
      status: 'awaiting_review',
      adversarial_review: {
        status: 'completed',
        summary: 'Encontró un problema de procesos huérfanos.',
        agent_type: 'codex',
        agent_model: 'gpt-5-codex',
        commit_sha: '01e7aa4',
        findings: [
          {
            id: 'F001',
            severity: 'blocker',
            title: 'Proceso huérfano en Windows',
            file: 'backend/runner.py',
            line: 84,
            detail: 'terminate() no mata el árbol de procesos.',
            suggestion: 'Usar CREATE_NEW_PROCESS_GROUP.',
            resolved: false,
          },
          {
            id: 'F002',
            severity: 'nit',
            title: 'Archivo sin uso',
            file: 'tsconfig.old.json',
            line: null,
            detail: 'Quedó residual.',
            suggestion: 'Borrar archivo.',
            resolved: false,
          },
        ],
      },
    })

    renderWithProviders(<AdversarialReviewTab task={task} onSwitchToChat={onSwitchToChat} />)

    const fixButton = screen.getByRole('button', { name: /Corregir seleccionados \(1\)/i })
    await user.click(fixButton)

    await waitFor(() => expect(sentMessage).toContain('F001 (backend/runner.py:84)'))
    expect(sentMessage).not.toContain('F002')
    expect(onSwitchToChat).toHaveBeenCalledTimes(1)

    const resolveButtons = screen.getAllByRole('button', { name: /Marcar resuelto/i })
    await user.click(resolveButtons[0])
    await waitFor(() => expect(patchedBody).toEqual({ finding_id: 'F001', resolved: true }))
  })
})
