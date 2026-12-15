import { describe, it, expect, vi, beforeAll, beforeEach, afterEach } from 'vitest'
import { screen, waitFor, within } from '@/test/test-utils'
import { renderWithProviders, userEvent } from '@/test/test-utils'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import { installRadixSelectPolyfills } from '@/test/radix-select-polyfills'
import type { AgentEffort, DetectedAgent, Repository } from '@dash-agent/shared'
import { useTaskUIStore } from '../../stores/task-ui-store'
import { useRepoStore } from '@/features/repos/stores/repo-store'
import { CreateTaskDialog } from '../create-task-dialog'
import { useTasks } from '../../hooks/use-tasks'

// ---------------------------------------------------------------------------
// Agent fixtures
// ---------------------------------------------------------------------------

/** Original fixture: a model without effort support (selector must stay hidden). */
const CLAUDE_BASIC: DetectedAgent = {
  id: 'claude-code',
  name: 'Claude Code',
  installed: true,
  version: '1.0.0',
  authenticated: true,
  models: [{ id: 'claude-sonnet-4-20250514', name: 'Claude Sonnet 4' }],
}

/** Claude with per-model effort levels (low -> high). */
const CLAUDE_WITH_EFFORT: DetectedAgent = {
  ...CLAUDE_BASIC,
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
    { id: 'claude-haiku-4-5', name: 'Claude Haiku 4.5' },
  ],
}

const CODEX_WITH_EFFORT: DetectedAgent = {
  id: 'codex',
  name: 'Codex',
  installed: true,
  version: '1.0.0',
  authenticated: true,
  models: [
    {
      id: 'gpt-5.1-codex',
      name: 'GPT-5.1 Codex',
      effort_levels: ['low', 'medium', 'high', 'xhigh'],
      default_effort: 'medium',
    },
  ],
}

const GEMINI_WITH_NOTICE: DetectedAgent = {
  id: 'gemini',
  name: 'Gemini',
  installed: true,
  version: '1.0.0',
  authenticated: true,
  models: [{ id: 'gemini-2.5-pro', name: 'Gemini 2.5 Pro' }],
  notice: 'Gemini CLI no longer supports personal Google accounts.',
}

/** API-based, so always detected as installed, but it can't run tasks. */
const OPENROUTER: DetectedAgent = {
  id: 'openrouter',
  name: 'OpenRouter',
  installed: true,
  version: null,
  authenticated: false,
  models: [{ id: 'anthropic/claude-sonnet-4', name: 'Claude Sonnet 4 (OpenRouter)' }],
}

/** API-based, so always installed, but it can't run until its API key is added. */
const MINIMAX_NO_KEY: DetectedAgent = {
  id: 'minimax',
  name: 'MiniMax',
  installed: true,
  version: null,
  authenticated: false,
  models: [{ id: 'MiniMax-M2', name: 'MiniMax M2' }],
}

/** A CLI that is installed but not logged in. */
const CODEX_LOGGED_OUT: DetectedAgent = { ...CODEX_WITH_EFFORT, authenticated: false }

const COPILOT_NOT_INSTALLED: DetectedAgent = {
  id: 'copilot',
  name: 'GitHub Copilot',
  installed: false,
  version: null,
  authenticated: false,
  models: [],
}

// Mutable agents list returned by the mocked hook (hoisted so vi.mock can see it)
const detectedAgentsMock = vi.hoisted(() => ({ current: [] as DetectedAgent[] }))
// Mutable default agent from Settings
const settingsMock = vi.hoisted(() => ({ defaultAgentType: 'claude-code' as string | null }))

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

// Mock detected agents hook to return controlled agent data
vi.mock('@/features/setup/hooks/use-detected-agents', () => ({
  useDetectedAgents: () => ({
    data: detectedAgentsMock.current,
    isLoading: false,
    isError: false,
  }),
}))

// Mock settings hook
vi.mock('@/features/setup/hooks/use-settings', () => ({
  useSettings: () => ({
    data: {
      default_agent_type: settingsMock.defaultAgentType,
      default_agent_model: null,
    },
    isLoading: false,
  }),
}))

// Mock agent display utility
vi.mock('../../utils/agent-display', () => ({
  getAgentDisplayInfo: (id: string) => ({
    name: id === 'claude-code' ? 'Claude Code' : id,
    icon: null,
  }),
}))

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

function setupStores(overrides?: {
  isCreateModalOpen?: boolean
  selectedRepoId?: string | null
  selectedRepo?: { id: string; name: string; url: string; default_branch: string } | null
  lastAgent?: { type: string | null; model: string | null; effort: AgentEffort | null }
  /** The model and effort remembered for each agent. */
  choices?: Record<string, { model: string | null; effort: AgentEffort | null }>
}) {
  useTaskUIStore.setState({
    isCreateModalOpen: overrides?.isCreateModalOpen ?? true,
    lastAgentType: overrides?.lastAgent?.type ?? null,
    lastAgentModel: overrides?.lastAgent?.model ?? null,
    lastAgentEffort: overrides?.lastAgent?.effort ?? null,
    lastAgentChoices: overrides?.choices ?? {},
  })

  if (overrides?.selectedRepoId !== undefined) {
    useRepoStore.setState({
      selectedRepoId: overrides.selectedRepoId,
      selectedRepo: (overrides.selectedRepo ?? null) as Repository | null,
    })
  } else {
    useRepoStore.setState({
      selectedRepoId: 'repo-1',
      selectedRepo: {
        id: 'repo-1',
        name: 'test-repo',
        url: 'file:///test',
        default_branch: 'main',
      } as any,
    })
  }
}

function mockCreateTaskEndpoint(response?: object, statusCode?: number) {
  server.use(
    http.post('*/api/tasks', async () => {
      if (statusCode && statusCode >= 400) {
        return HttpResponse.json(
          response ?? { error: 'Server error' },
          { status: statusCode }
        )
      }
      return HttpResponse.json(
        response ?? {
          id: 'new-task-1',
          title: 'Test',
          status: 'draft',
          description: '',
          user_input: 'Test input',
          repository_id: 'repo-1',
          created_at: new Date().toISOString(),
          updated_at: new Date().toISOString(),
          pr_url: null,
          pr_number: null,
          branch_name: null,
          agent_type: 'claude-code',
          agent_model: null,
          spec: null,
          plan: null,
          context_files: [],
          target_branch: 'main',
          repo_url: '',
        }
      )
    })
  )
}

/**
 * Replaces the create endpoint with one that records the request body.
 * Read `captured.body` after the submit has settled.
 */
function captureCreateTaskPayload() {
  const captured: { body: Record<string, unknown> | null } = { body: null }
  server.use(
    http.post('*/api/tasks', async ({ request }) => {
      captured.body = (await request.json()) as Record<string, unknown>
      return HttpResponse.json({
        id: 'new-task-captured',
        title: 'Captured',
        status: 'draft',
        description: 'Captured',
        user_input: 'Captured',
        repository_id: 'repo-1',
        created_at: new Date().toISOString(),
        updated_at: new Date().toISOString(),
        pr_url: null,
        pr_number: null,
        branch_name: null,
        agent_type: 'claude-code',
        agent_model: null,
        agent_effort: null,
        context_files: [],
        target_branch: 'main',
        repo_url: '',
      })
    })
  )
  return captured
}

type User = ReturnType<typeof userEvent.setup>

/** Opens a Radix Select by its label and picks an option by accessible name. */
async function chooseOption(user: User, label: string, option: string | RegExp) {
  await user.click(screen.getByLabelText(label))
  const listbox = await screen.findByRole('listbox')
  await user.click(within(listbox).getByRole('option', { name: option }))
}

async function fillAndSubmit(user: User, text = 'Implement the effort selector') {
  await user.type(screen.getByLabelText('What do you need?'), text)
  await user.click(screen.getByRole('button', { name: /Create Task/i }))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

describe('CreateTaskDialog', () => {
  beforeAll(() => {
    installRadixSelectPolyfills()
  })

  beforeEach(() => {
    detectedAgentsMock.current = [CLAUDE_BASIC]
    settingsMock.defaultAgentType = 'claude-code'
    setupStores()
    // Default MSW handler for task creation
    mockCreateTaskEndpoint()
    // Also mock the agents endpoint since useDetectedAgents might call it
    server.use(
      http.get('*/api/setup/agents', () => {
        return HttpResponse.json({
          agents: [
            {
              id: 'claude-code',
              name: 'Claude Code',
              installed: true,
              models: [{ id: 'claude-sonnet-4-20250514', name: 'Claude Sonnet 4' }],
            },
          ],
        })
      }),
      http.get('*/api/setup/settings', () => {
        return HttpResponse.json({
          default_agent_type: 'claude-code',
          default_agent_model: null,
        })
      })
    )
  })

  afterEach(() => {
    vi.clearAllMocks()
  })

  it('renders dialog when isCreateModalOpen is true', () => {
    renderWithProviders(<CreateTaskDialog />)

    expect(screen.getByText('New Task')).toBeInTheDocument()
    expect(screen.getByLabelText('What do you need?')).toBeInTheDocument()
  })

  it('does not render dialog content when isCreateModalOpen is false', () => {
    useTaskUIStore.setState({ isCreateModalOpen: false })
    renderWithProviders(<CreateTaskDialog />)

    expect(screen.queryByText('New Task')).not.toBeInTheDocument()
  })

  it('disables submit button when text input is empty', () => {
    renderWithProviders(<CreateTaskDialog />)

    const submitButton = screen.getByRole('button', { name: /Create Task/i })
    expect(submitButton).toBeDisabled()
  })

  it('disables submit button when no repo is selected', () => {
    setupStores({ isCreateModalOpen: true, selectedRepoId: null, selectedRepo: null })
    renderWithProviders(<CreateTaskDialog />)

    const submitButton = screen.getByRole('button', { name: /Create Task/i })
    expect(submitButton).toBeDisabled()
  })

  it('enables submit button when text is entered and repo is selected', async () => {
    const user = userEvent.setup()
    renderWithProviders(<CreateTaskDialog />)

    const textarea = screen.getByLabelText('What do you need?')
    await user.type(textarea, 'Add a date filter')

    const submitButton = screen.getByRole('button', { name: /Create Task/i })
    expect(submitButton).toBeEnabled()
  })

  it('submits successfully and closes dialog', async () => {
    const user = userEvent.setup()
    const { toast } = await import('sonner')

    renderWithProviders(<CreateTaskDialog />)

    const textarea = screen.getByLabelText('What do you need?')
    await user.type(textarea, 'Add a date filter to the transactions list')

    const submitButton = screen.getByRole('button', { name: /Create Task/i })
    await user.click(submitButton)

    await waitFor(() => {
      expect(toast.success).toHaveBeenCalledWith('Task created', expect.anything())
    })

    // Dialog should close
    await waitFor(() => {
      expect(useTaskUIStore.getState().isCreateModalOpen).toBe(false)
    })
  })

  it('shows error toast when task creation fails', async () => {
    mockCreateTaskEndpoint({ error: 'Internal server error' }, 500)

    const user = userEvent.setup()
    const { toast } = await import('sonner')

    renderWithProviders(<CreateTaskDialog />)

    const textarea = screen.getByLabelText('What do you need?')
    await user.type(textarea, 'Some task that will fail')

    const submitButton = screen.getByRole('button', { name: /Create Task/i })
    await user.click(submitButton)

    await waitFor(() => {
      expect(toast.error).toHaveBeenCalledWith('Failed to create task', expect.anything())
    })
  })

  it('persists last agent type in store after successful creation', async () => {
    const user = userEvent.setup()

    renderWithProviders(<CreateTaskDialog />)

    const textarea = screen.getByLabelText('What do you need?')
    await user.type(textarea, 'Test task for agent persistence')

    const submitButton = screen.getByRole('button', { name: /Create Task/i })
    await user.click(submitButton)

    await waitFor(() => {
      const state = useTaskUIStore.getState()
      expect(state.lastAgentType).toBe('claude-code')
    })
  })

  it('sends correct payload in POST /api/tasks request', async () => {
    // Capture the request body sent to the server
    let capturedPayload: Record<string, unknown> | null = null

    server.use(
      http.post('*/api/tasks', async ({ request }) => {
        capturedPayload = (await request.json()) as Record<string, unknown>
        return HttpResponse.json({
          id: 'new-task-payload',
          title: 'Add a date filter',
          status: 'draft',
          description: 'Add a date filter',
          user_input: 'Add a date filter',
          repository_id: 'repo-1',
          created_at: new Date().toISOString(),
          updated_at: new Date().toISOString(),
          pr_url: null,
          pr_number: null,
          branch_name: null,
          agent_type: 'claude-code',
          agent_model: null,
          spec: null,
          plan: null,
          context_files: [],
          target_branch: 'main',
          repo_url: '',
        })
      })
    )

    const user = userEvent.setup()
    renderWithProviders(<CreateTaskDialog />)

    const textarea = screen.getByLabelText('What do you need?')
    await user.type(textarea, 'Add a date filter')

    const submitButton = screen.getByRole('button', { name: /Create Task/i })
    await user.click(submitButton)

    await waitFor(() => {
      expect(capturedPayload).not.toBeNull()
    })

    expect(capturedPayload).toMatchObject({
      repository_id: 'repo-1',
      user_input: 'Add a date filter',
      title: 'Add a date filter',
      repo_url: expect.any(String),
      target_branch: 'main',
      context_files: [],
      agent_type: 'claude-code',
    })

    // Verify description mirrors user_input
    expect(capturedPayload!.description).toBe('Add a date filter')
  })

  // -------------------------------------------------------------------------
  // Reasoning effort
  // -------------------------------------------------------------------------

  describe('effort selection', () => {
    it('hides the Effort select when the model exposes no effort levels', () => {
      renderWithProviders(<CreateTaskDialog />)

      expect(screen.getByLabelText('Model')).toBeInTheDocument()
      expect(screen.queryByLabelText('Effort')).not.toBeInTheDocument()
    })

    it('sends agent_effort null when the model has no effort levels', async () => {
      const captured = captureCreateTaskPayload()
      const user = userEvent.setup()
      renderWithProviders(<CreateTaskDialog />)

      await fillAndSubmit(user)

      await waitFor(() => expect(captured.body).not.toBeNull())
      expect(captured.body).toMatchObject({ agent_type: 'claude-code', agent_effort: null })
    })

    it('shows "Default (<provider default>)" followed by the model levels', async () => {
      detectedAgentsMock.current = [CLAUDE_WITH_EFFORT]
      const user = userEvent.setup()
      renderWithProviders(<CreateTaskDialog />)

      const effortTrigger = screen.getByLabelText('Effort')
      expect(effortTrigger).toHaveTextContent('Default (High)')

      await user.click(effortTrigger)
      const listbox = await screen.findByRole('listbox')
      const optionLabels = within(listbox)
        .getAllByRole('option')
        .map((option) => option.textContent?.trim())

      expect(optionLabels).toEqual(['Default (High)', 'Low', 'Medium', 'High', 'Extra high', 'Max'])
    })

    it('sends the chosen agent_effort and remembers it', async () => {
      detectedAgentsMock.current = [CLAUDE_WITH_EFFORT]
      const captured = captureCreateTaskPayload()
      const user = userEvent.setup()
      renderWithProviders(<CreateTaskDialog />)

      await chooseOption(user, 'Effort', 'Max')
      expect(screen.getByLabelText('Effort')).toHaveTextContent('Max')

      await fillAndSubmit(user)

      await waitFor(() => expect(captured.body).not.toBeNull())
      expect(captured.body).toMatchObject({
        agent_type: 'claude-code',
        agent_model: 'claude-opus-4-5',
        agent_effort: 'max',
      })
      await waitFor(() => {
        const state = useTaskUIStore.getState()
        expect(state.lastAgentModel).toBe('claude-opus-4-5')
        expect(state.lastAgentEffort).toBe('max')
      })
    })

    it('sends agent_effort null when "Default" is kept', async () => {
      detectedAgentsMock.current = [CLAUDE_WITH_EFFORT]
      const captured = captureCreateTaskPayload()
      const user = userEvent.setup()
      renderWithProviders(<CreateTaskDialog />)

      await fillAndSubmit(user)

      await waitFor(() => expect(captured.body).not.toBeNull())
      expect(captured.body).toMatchObject({ agent_model: 'claude-opus-4-5', agent_effort: null })
    })

    it('resets effort to Default when the new model does not support it', async () => {
      detectedAgentsMock.current = [CLAUDE_WITH_EFFORT]
      const captured = captureCreateTaskPayload()
      const user = userEvent.setup()
      renderWithProviders(<CreateTaskDialog />)

      await chooseOption(user, 'Effort', 'Max')
      // Sonnet only supports low/medium/high
      await chooseOption(user, 'Model', 'Claude Sonnet 4.5')

      expect(screen.getByLabelText('Effort')).toHaveTextContent('Default (Medium)')

      await fillAndSubmit(user)

      await waitFor(() => expect(captured.body).not.toBeNull())
      expect(captured.body).toMatchObject({ agent_model: 'claude-sonnet-4-5', agent_effort: null })
    })

    it('does not bring back the discarded effort when returning to the original model', async () => {
      detectedAgentsMock.current = [CLAUDE_WITH_EFFORT]
      const user = userEvent.setup()
      renderWithProviders(<CreateTaskDialog />)

      await chooseOption(user, 'Effort', 'Max')
      await chooseOption(user, 'Model', 'Claude Sonnet 4.5')
      await chooseOption(user, 'Model', 'Claude Opus 4.5')

      // The reset is real state, not just hidden: Opus supports 'max' but it was discarded
      expect(screen.getByLabelText('Effort')).toHaveTextContent('Default (High)')
    })

    it('keeps effort when the new model supports it', async () => {
      detectedAgentsMock.current = [CLAUDE_WITH_EFFORT]
      const user = userEvent.setup()
      renderWithProviders(<CreateTaskDialog />)

      await chooseOption(user, 'Effort', 'High')
      await chooseOption(user, 'Model', 'Claude Sonnet 4.5')

      expect(screen.getByLabelText('Effort')).toHaveTextContent('High')
    })

    it('carries the effort over when switching agents if the new model supports it', async () => {
      detectedAgentsMock.current = [CLAUDE_WITH_EFFORT, CODEX_WITH_EFFORT]
      const captured = captureCreateTaskPayload()
      const user = userEvent.setup()
      renderWithProviders(<CreateTaskDialog />)

      await chooseOption(user, 'Effort', 'High')
      await chooseOption(user, 'Agent', /codex/i)

      expect(screen.getByLabelText('Model')).toHaveTextContent('GPT-5.1 Codex')
      expect(screen.getByLabelText('Effort')).toHaveTextContent('High')

      await fillAndSubmit(user)

      await waitFor(() => expect(captured.body).not.toBeNull())
      expect(captured.body).toMatchObject({
        agent_type: 'codex',
        agent_model: 'gpt-5.1-codex',
        agent_effort: 'high',
      })
    })

    it('preselects the model and effort last used with the agent that is picked', async () => {
      detectedAgentsMock.current = [CLAUDE_WITH_EFFORT, CODEX_WITH_EFFORT]
      setupStores({
        lastAgent: { type: 'codex', model: 'gpt-5.1-codex', effort: 'low' },
        choices: {
          'claude-code': { model: 'claude-sonnet-4-5', effort: 'high' },
          codex: { model: 'gpt-5.1-codex', effort: 'low' },
        },
      })
      const captured = captureCreateTaskPayload()
      const user = userEvent.setup()
      renderWithProviders(<CreateTaskDialog />)

      await chooseOption(user, 'Agent', /claude code/i)

      // Not Opus, the first model of Claude Code
      expect(screen.getByLabelText('Model')).toHaveTextContent('Claude Sonnet 4.5')
      expect(screen.getByLabelText('Effort')).toHaveTextContent('High')

      await fillAndSubmit(user)

      await waitFor(() => expect(captured.body).not.toBeNull())
      expect(captured.body).toMatchObject({
        agent_type: 'claude-code',
        agent_model: 'claude-sonnet-4-5',
        agent_effort: 'high',
      })
    })

    it('keeps the "Default" effort that was last used with the agent', async () => {
      detectedAgentsMock.current = [CLAUDE_WITH_EFFORT, CODEX_WITH_EFFORT]
      setupStores({
        lastAgent: { type: 'codex', model: 'gpt-5.1-codex', effort: 'low' },
        choices: { 'claude-code': { model: 'claude-sonnet-4-5', effort: null } },
      })
      const user = userEvent.setup()
      renderWithProviders(<CreateTaskDialog />)

      await chooseOption(user, 'Agent', /claude code/i)

      expect(screen.getByLabelText('Model')).toHaveTextContent('Claude Sonnet 4.5')
      expect(screen.getByLabelText('Effort')).toHaveTextContent('Default (Medium)')
    })

    it('uses the first model when the one remembered for the agent is no longer offered', async () => {
      detectedAgentsMock.current = [CLAUDE_WITH_EFFORT, CODEX_WITH_EFFORT]
      setupStores({
        lastAgent: { type: 'codex', model: 'gpt-5.1-codex', effort: 'low' },
        choices: { 'claude-code': { model: 'claude-retired-1', effort: 'max' } },
      })
      const user = userEvent.setup()
      renderWithProviders(<CreateTaskDialog />)

      await chooseOption(user, 'Agent', /claude code/i)

      expect(screen.getByLabelText('Model')).toHaveTextContent('Claude Opus 4.5')
      // As before: the effort on screen (Codex's Low) carries over, Opus supports it
      expect(screen.getByLabelText('Effort')).toHaveTextContent('Low')
    })

    it('remembers the choice per agent when the task is created', async () => {
      detectedAgentsMock.current = [CLAUDE_WITH_EFFORT, CODEX_WITH_EFFORT]
      setupStores({ choices: { codex: { model: 'gpt-5.1-codex', effort: 'low' } } })
      captureCreateTaskPayload()
      const user = userEvent.setup()
      renderWithProviders(<CreateTaskDialog />)

      await chooseOption(user, 'Model', 'Claude Sonnet 4.5')
      await fillAndSubmit(user)

      await waitFor(() =>
        expect(useTaskUIStore.getState().lastAgentChoices).toEqual({
          codex: { model: 'gpt-5.1-codex', effort: 'low' },
          'claude-code': { model: 'claude-sonnet-4-5', effort: null },
        }),
      )
    })

    it('resets effort when switching agents if the new model does not support it', async () => {
      detectedAgentsMock.current = [CLAUDE_WITH_EFFORT, CODEX_WITH_EFFORT]
      const user = userEvent.setup()
      renderWithProviders(<CreateTaskDialog />)

      await chooseOption(user, 'Effort', 'Max')
      await chooseOption(user, 'Agent', /codex/i)

      expect(screen.getByLabelText('Effort')).toHaveTextContent('Default (Medium)')
    })

    it('hides the Effort select after switching to a model without levels', async () => {
      detectedAgentsMock.current = [CLAUDE_WITH_EFFORT]
      const captured = captureCreateTaskPayload()
      const user = userEvent.setup()
      renderWithProviders(<CreateTaskDialog />)

      await chooseOption(user, 'Effort', 'Max')
      await chooseOption(user, 'Model', 'Claude Haiku 4.5')

      expect(screen.queryByLabelText('Effort')).not.toBeInTheDocument()

      await fillAndSubmit(user)

      await waitFor(() => expect(captured.body).not.toBeNull())
      expect(captured.body).toMatchObject({ agent_model: 'claude-haiku-4-5', agent_effort: null })
    })

    it('restores a remembered effort that the remembered model supports', () => {
      detectedAgentsMock.current = [CLAUDE_WITH_EFFORT]
      setupStores({ lastAgent: { type: 'claude-code', model: 'claude-sonnet-4-5', effort: 'high' } })
      renderWithProviders(<CreateTaskDialog />)

      expect(screen.getByLabelText('Model')).toHaveTextContent('Claude Sonnet 4.5')
      expect(screen.getByLabelText('Effort')).toHaveTextContent('High')
    })

    it('self-heals a remembered effort that the model does not support', async () => {
      detectedAgentsMock.current = [CLAUDE_WITH_EFFORT]
      // 'max' is not offered by Sonnet
      setupStores({ lastAgent: { type: 'claude-code', model: 'claude-sonnet-4-5', effort: 'max' } })
      const captured = captureCreateTaskPayload()
      const user = userEvent.setup()
      renderWithProviders(<CreateTaskDialog />)

      expect(screen.getByLabelText('Effort')).toHaveTextContent('Default (Medium)')

      await fillAndSubmit(user)

      await waitFor(() => expect(captured.body).not.toBeNull())
      expect(captured.body).toMatchObject({ agent_model: 'claude-sonnet-4-5', agent_effort: null })
      await waitFor(() => expect(useTaskUIStore.getState().lastAgentEffort).toBeNull())
    })

    it('falls back to the default agent when the remembered agent is not installed', async () => {
      detectedAgentsMock.current = [CLAUDE_WITH_EFFORT]
      setupStores({ lastAgent: { type: 'codex', model: 'gpt-5-codex', effort: 'high' } })
      const captured = captureCreateTaskPayload()
      const user = userEvent.setup()
      renderWithProviders(<CreateTaskDialog />)

      expect(screen.getByLabelText('Agent')).toHaveTextContent('Claude Code')

      await fillAndSubmit(user)

      await waitFor(() => expect(captured.body).not.toBeNull())
      // Opus supports 'high', so the remembered effort carries over
      expect(captured.body).toMatchObject({
        agent_type: 'claude-code',
        agent_model: 'claude-opus-4-5',
        agent_effort: 'high',
      })
    })
  })

  // -------------------------------------------------------------------------
  // Agents that can't run tasks
  // -------------------------------------------------------------------------

  describe('agents that cannot run tasks', () => {
    it('does not offer OpenRouter', async () => {
      detectedAgentsMock.current = [CLAUDE_BASIC, OPENROUTER, CODEX_WITH_EFFORT]
      const user = userEvent.setup()
      renderWithProviders(<CreateTaskDialog />)

      await user.click(screen.getByLabelText('Agent'))
      const listbox = await screen.findByRole('listbox')
      const optionLabels = within(listbox)
        .getAllByRole('option')
        .map((option) => option.textContent?.trim())

      expect(optionLabels).toEqual(['Claude Code', 'codex'])
    })

    it('does not start from OpenRouter when it is the default agent in Settings', async () => {
      settingsMock.defaultAgentType = 'openrouter'
      detectedAgentsMock.current = [OPENROUTER, CLAUDE_BASIC]
      const captured = captureCreateTaskPayload()
      const user = userEvent.setup()
      renderWithProviders(<CreateTaskDialog />)

      expect(screen.getByLabelText('Agent')).toHaveTextContent('Claude Code')

      await fillAndSubmit(user)

      await waitFor(() => expect(captured.body).not.toBeNull())
      expect(captured.body).toMatchObject({
        agent_type: 'claude-code',
        agent_model: 'claude-sonnet-4-20250514',
      })
    })

    it('heals a remembered OpenRouter choice to an agent that runs tasks', async () => {
      detectedAgentsMock.current = [OPENROUTER, CLAUDE_BASIC]
      setupStores({ lastAgent: { type: 'openrouter', model: 'anthropic/claude-sonnet-4', effort: null } })
      const captured = captureCreateTaskPayload()
      const user = userEvent.setup()
      renderWithProviders(<CreateTaskDialog />)

      expect(screen.getByLabelText('Agent')).toHaveTextContent('Claude Code')

      await fillAndSubmit(user)

      await waitFor(() => expect(captured.body).not.toBeNull())
      expect(captured.body).toMatchObject({
        agent_type: 'claude-code',
        agent_model: 'claude-sonnet-4-20250514',
      })
      await waitFor(() => expect(useTaskUIStore.getState().lastAgentType).toBe('claude-code'))
    })

    it('sends no agent when OpenRouter is the only one detected', async () => {
      detectedAgentsMock.current = [OPENROUTER]
      setupStores({ lastAgent: { type: 'openrouter', model: 'anthropic/claude-sonnet-4', effort: null } })
      const captured = captureCreateTaskPayload()
      const user = userEvent.setup()
      renderWithProviders(<CreateTaskDialog />)

      expect(screen.queryByLabelText('Agent')).not.toBeInTheDocument()

      await fillAndSubmit(user)

      await waitFor(() => expect(captured.body).not.toBeNull())
      expect(captured.body).not.toHaveProperty('agent_type')
      expect(captured.body).not.toHaveProperty('agent_model')
    })
  })

  // -------------------------------------------------------------------------
  // Agents that are not installed or not set up
  // -------------------------------------------------------------------------

  describe('agents that are not installed or not set up', () => {
    const NO_AGENT_MESSAGE = /No agent can run tasks yet/

    it('lists them disabled, with the reason and where to fix it', async () => {
      detectedAgentsMock.current = [CLAUDE_BASIC, MINIMAX_NO_KEY, CODEX_LOGGED_OUT, COPILOT_NOT_INSTALLED]
      const user = userEvent.setup()
      renderWithProviders(<CreateTaskDialog />)

      await user.click(screen.getByLabelText('Agent'))
      const listbox = await screen.findByRole('listbox')
      const option = (name: RegExp) => within(listbox).getByRole('option', { name })

      expect(within(listbox).getAllByRole('option')).toHaveLength(4)
      expect(option(/Claude Code/)).not.toHaveAttribute('aria-disabled')

      expect(option(/minimax/)).toHaveAttribute('aria-disabled', 'true')
      expect(option(/minimax/)).toHaveTextContent('Not configured · Settings → Connections')

      // A CLI is set up by logging in to it, not in Settings
      expect(option(/codex/)).toHaveAttribute('aria-disabled', 'true')
      expect(option(/codex/)).toHaveTextContent('Not configured · Log in to its CLI')

      expect(option(/copilot/)).toHaveAttribute('aria-disabled', 'true')
      expect(option(/copilot/)).toHaveTextContent('Not installed')
    })

    it('does not start from the default agent in Settings when it is not set up', async () => {
      settingsMock.defaultAgentType = 'minimax'
      detectedAgentsMock.current = [MINIMAX_NO_KEY, CLAUDE_BASIC]
      const captured = captureCreateTaskPayload()
      const user = userEvent.setup()
      renderWithProviders(<CreateTaskDialog />)

      expect(screen.getByLabelText('Agent')).toHaveTextContent('Claude Code')

      await fillAndSubmit(user)

      await waitFor(() => expect(captured.body).not.toBeNull())
      expect(captured.body).toMatchObject({
        agent_type: 'claude-code',
        agent_model: 'claude-sonnet-4-20250514',
      })
    })

    it('heals a remembered choice of an agent that is not set up', async () => {
      detectedAgentsMock.current = [MINIMAX_NO_KEY, CLAUDE_BASIC]
      setupStores({ lastAgent: { type: 'minimax', model: 'MiniMax-M2', effort: null } })
      const captured = captureCreateTaskPayload()
      const user = userEvent.setup()
      renderWithProviders(<CreateTaskDialog />)

      expect(screen.getByLabelText('Agent')).toHaveTextContent('Claude Code')
      expect(screen.getByLabelText('Model')).toHaveTextContent('Claude Sonnet 4')

      await fillAndSubmit(user)

      await waitFor(() => expect(captured.body).not.toBeNull())
      expect(captured.body).toMatchObject({
        agent_type: 'claude-code',
        agent_model: 'claude-sonnet-4-20250514',
      })
      await waitFor(() => expect(useTaskUIStore.getState().lastAgentType).toBe('claude-code'))
    })

    it('cannot create the task when none of the agents can run it', async () => {
      const claudeNotInstalled: DetectedAgent = {
        ...CLAUDE_BASIC,
        installed: false,
        authenticated: false,
        models: [],
      }
      detectedAgentsMock.current = [claudeNotInstalled, MINIMAX_NO_KEY]
      setupStores({ lastAgent: { type: 'minimax', model: 'MiniMax-M2', effort: null } })
      const user = userEvent.setup()
      renderWithProviders(<CreateTaskDialog />)

      await user.type(screen.getByLabelText('What do you need?'), 'Add a date filter')

      expect(screen.getByText(NO_AGENT_MESSAGE)).toBeInTheDocument()
      for (const name of [/Create Task/i, /Create & Execute/i]) {
        const button = screen.getByRole('button', { name })
        expect(button).toBeDisabled()
        expect(button).toHaveAccessibleDescription(NO_AGENT_MESSAGE)
      }
    })

    it('says nothing about it while an agent can run the task', () => {
      detectedAgentsMock.current = [CLAUDE_BASIC, MINIMAX_NO_KEY]
      renderWithProviders(<CreateTaskDialog />)

      expect(screen.queryByText(NO_AGENT_MESSAGE)).not.toBeInTheDocument()
    })
  })

  // -------------------------------------------------------------------------
  // Agent notice
  // -------------------------------------------------------------------------

  describe('agent notice', () => {
    it('shows the notice only while an agent that has one is selected', async () => {
      detectedAgentsMock.current = [CLAUDE_WITH_EFFORT, GEMINI_WITH_NOTICE]
      const user = userEvent.setup()
      renderWithProviders(<CreateTaskDialog />)

      expect(screen.queryByText(GEMINI_WITH_NOTICE.notice!)).not.toBeInTheDocument()

      await chooseOption(user, 'Agent', /gemini/i)

      expect(screen.getByText(GEMINI_WITH_NOTICE.notice!)).toBeInTheDocument()
      expect(screen.getByLabelText('Agent')).toHaveAccessibleDescription(GEMINI_WITH_NOTICE.notice!)
      // Gemini's model has no effort levels
      expect(screen.queryByLabelText('Effort')).not.toBeInTheDocument()

      await chooseOption(user, 'Agent', /claude code/i)

      expect(screen.queryByText(GEMINI_WITH_NOTICE.notice!)).not.toBeInTheDocument()
    })
  })

  // -------------------------------------------------------------------------
  // Create & Execute
  // -------------------------------------------------------------------------

  it('refetches the board once after Create & Execute', async () => {
    let listGets = 0
    server.use(
      http.get('*/api/tasks', () => {
        listGets++
        return HttpResponse.json([])
      }),
      http.post('*/api/tasks/:id/start', () => HttpResponse.json({ status: 'started' }))
    )
    function Board() {
      useTasks({ repository_id: 'repo-1' })
      return null
    }
    const user = userEvent.setup()
    renderWithProviders(
      <>
        <Board />
        <CreateTaskDialog />
      </>
    )
    await waitFor(() => expect(listGets).toBe(1))

    await user.type(screen.getByLabelText('What do you need?'), 'Add a date filter')
    await user.click(screen.getByRole('button', { name: /Create & Execute/i }))
    await waitFor(() => expect(useTaskUIStore.getState().drawerTaskId).toBe('new-task-1'))
    // Past the gathered refresh's window, so a late second refetch would show
    await new Promise((resolve) => setTimeout(resolve, 200))

    expect(listGets).toBe(2)
  })
})
