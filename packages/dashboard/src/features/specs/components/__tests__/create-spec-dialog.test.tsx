import { describe, it, expect, vi, beforeAll, beforeEach } from 'vitest'
import { screen, waitFor, within } from '@/test/test-utils'
import { renderWithProviders, userEvent } from '@/test/test-utils'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import { installRadixSelectPolyfills } from '@/test/radix-select-polyfills'
import type { DetectedAgent } from '@dash-agent/shared'
import { useTaskUIStore } from '@/features/tasks/stores/task-ui-store'
import { useRepoStore } from '@/features/repos/stores/repo-store'
import { useSpecUIStore } from '../../stores/spec-ui-store'
import { CreateSpecDialog } from '../create-spec-dialog'

// ---------------------------------------------------------------------------
// Mocks
// ---------------------------------------------------------------------------

vi.mock('sonner', () => ({
  toast: {
    success: vi.fn(),
    error: vi.fn(),
    info: vi.fn(),
  },
}))

const CLAUDE: DetectedAgent = {
  id: 'claude-code',
  name: 'Claude Code',
  installed: true,
  version: '1.0.0',
  authenticated: true,
  models: [
    {
      id: 'claude-opus-4-5',
      name: 'Claude Opus 4.5',
      effort_levels: ['low', 'medium', 'high', 'xhigh', 'max'],
      default_effort: 'high',
    },
    {
      id: 'claude-sonnet-4-5',
      name: 'Claude Sonnet 4.5',
      effort_levels: ['low', 'medium', 'high'],
      default_effort: 'medium',
    },
  ],
}

vi.mock('@/features/setup/hooks/use-detected-agents', () => ({
  useDetectedAgents: () => ({ data: [CLAUDE], isLoading: false, isError: false }),
}))

vi.mock('@/features/setup/hooks/use-settings', () => ({
  useSettings: () => ({
    data: { default_agent_type: 'claude-code', default_agent_model: null },
    isLoading: false,
  }),
}))

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

function captureCreateSpecPayload() {
  const captured: { body: Record<string, unknown> | null } = { body: null }
  server.use(
    http.post('*/api/specs', async ({ request }) => {
      captured.body = (await request.json()) as Record<string, unknown>
      return HttpResponse.json({
        id: 'spec-1',
        repository_id: 'repo-1',
        title: 'Spec',
        user_input: 'Spec',
        draft_spec: null,
        final_spec: null,
        agent_type: 'claude-code',
        agent_model: 'claude-opus-4-5',
        agent_effort: null,
        status: 'draft',
        task_id: null,
        created_at: new Date().toISOString(),
        updated_at: new Date().toISOString(),
      })
    }),
    http.post('*/api/specs/:id/refine', () => HttpResponse.json({ status: 'generating' }))
  )
  return captured
}

type User = ReturnType<typeof userEvent.setup>

async function chooseOption(user: User, label: string, option: string | RegExp) {
  await user.click(screen.getByLabelText(label))
  const listbox = await screen.findByRole('listbox')
  await user.click(within(listbox).getByRole('option', { name: option }))
}

async function fillAndSubmit(user: User) {
  await user.type(screen.getByLabelText('What do you want to build?'), 'Notification system')
  await user.click(screen.getByRole('button', { name: /Generate Spec/i }))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

describe('CreateSpecDialog — agent effort', () => {
  beforeAll(() => {
    installRadixSelectPolyfills()
  })

  beforeEach(() => {
    useSpecUIStore.setState({ isCreateModalOpen: true })
    useRepoStore.setState({ selectedRepoId: 'repo-1' })
  })

  it('sends the chosen agent_effort and remembers the agent choice', async () => {
    const captured = captureCreateSpecPayload()
    const user = userEvent.setup()
    renderWithProviders(<CreateSpecDialog />)

    expect(screen.getByLabelText('Effort')).toHaveTextContent('Default (High)')
    await chooseOption(user, 'Effort', 'Extra high')

    await fillAndSubmit(user)

    await waitFor(() => expect(captured.body).not.toBeNull())
    expect(captured.body).toMatchObject({
      agent_type: 'claude-code',
      agent_model: 'claude-opus-4-5',
      agent_effort: 'xhigh',
    })
    await waitFor(() => {
      const state = useTaskUIStore.getState()
      expect(state.lastAgentType).toBe('claude-code')
      expect(state.lastAgentEffort).toBe('xhigh')
    })
  })

  it('starts from the remembered choice and self-heals an unsupported effort', async () => {
    useTaskUIStore.setState({
      lastAgentType: 'claude-code',
      lastAgentModel: 'claude-sonnet-4-5',
      lastAgentEffort: 'max', // not offered by Sonnet
    })
    const captured = captureCreateSpecPayload()
    const user = userEvent.setup()
    renderWithProviders(<CreateSpecDialog />)

    expect(screen.getByLabelText('Model')).toHaveTextContent('Claude Sonnet 4.5')
    expect(screen.getByLabelText('Effort')).toHaveTextContent('Default (Medium)')

    await fillAndSubmit(user)

    await waitFor(() => expect(captured.body).not.toBeNull())
    expect(captured.body).toMatchObject({ agent_model: 'claude-sonnet-4-5', agent_effort: null })
  })
})
