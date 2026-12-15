import { describe, it, expect, vi, beforeAll, beforeEach } from 'vitest'
import { screen, waitFor, within } from '@/test/test-utils'
import { renderWithProviders, userEvent } from '@/test/test-utils'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import { installRadixSelectPolyfills } from '@/test/radix-select-polyfills'
import { createMockTask } from '@/test/fixtures'
import type { DetectedAgent, UpdateTaskInput } from '@dash-agent/shared'
import type { Task } from '../../types'
import { useTaskUIStore } from '../../stores/task-ui-store'
import { AgentModelSelector } from '../agent-model-selector'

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
    { id: 'claude-haiku-4-5', name: 'Claude Haiku 4.5' },
  ],
}

const GEMINI: DetectedAgent = {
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
  models: [
    { id: 'MiniMax-M2', name: 'MiniMax M2' },
    { id: 'MiniMax-M1', name: 'MiniMax M1' },
  ],
}

/** A CLI that is installed but not logged in. */
const CODEX_LOGGED_OUT: DetectedAgent = {
  id: 'codex',
  name: 'Codex',
  installed: true,
  version: '1.0.0',
  authenticated: false,
  models: [{ id: 'gpt-5-codex', name: 'GPT-5 Codex' }],
}

const COPILOT_NOT_INSTALLED: DetectedAgent = {
  id: 'copilot',
  name: 'GitHub Copilot',
  installed: false,
  version: null,
  authenticated: false,
  models: [],
}

const detectedAgentsMock = vi.hoisted(() => ({ current: [] as DetectedAgent[] }))
const settingsMock = vi.hoisted(() => ({ defaultAgentType: 'claude-code' as string | null }))

vi.mock('@/features/setup/hooks/use-detected-agents', () => ({
  useDetectedAgents: () => ({
    data: detectedAgentsMock.current,
    isLoading: false,
    isError: false,
  }),
}))

vi.mock('@/features/setup/hooks/use-settings', () => ({
  useSettings: () => ({
    data: { default_agent_type: settingsMock.defaultAgentType, default_agent_model: null },
    isLoading: false,
  }),
}))

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/** Records every PATCH body and echoes the merged task back. */
function capturePatches(task: Task) {
  const bodies: UpdateTaskInput[] = []
  server.use(
    http.patch('*/api/tasks/:id', async ({ request }) => {
      const body = (await request.json()) as UpdateTaskInput
      bodies.push(body)
      return HttpResponse.json({ ...task, ...body })
    })
  )
  return bodies
}

type User = ReturnType<typeof userEvent.setup>

async function chooseOption(user: User, label: string, option: string | RegExp) {
  await user.click(screen.getByLabelText(label))
  const listbox = await screen.findByRole('listbox')
  await user.click(within(listbox).getByRole('option', { name: option }))
}

function opusTask(overrides: Partial<Task> = {}): Task {
  return createMockTask({
    status: 'draft',
    agent_type: 'claude-code',
    agent_model: 'claude-opus-4-5',
    agent_effort: 'max',
    ...overrides,
  })
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

describe('AgentModelSelector', () => {
  beforeAll(() => {
    installRadixSelectPolyfills()
  })

  beforeEach(() => {
    detectedAgentsMock.current = [CLAUDE, GEMINI]
    settingsMock.defaultAgentType = 'claude-code'
  })

  it('shows the stored effort in the Effort select', () => {
    renderWithProviders(<AgentModelSelector task={opusTask()} />)

    expect(screen.getByLabelText('Effort')).toHaveTextContent('Max')
  })

  it('sends agent_effort when the effort changes and remembers it', async () => {
    const task = opusTask()
    const patches = capturePatches(task)
    const user = userEvent.setup()
    renderWithProviders(<AgentModelSelector task={task} />)

    await chooseOption(user, 'Effort', 'Low')

    await waitFor(() => expect(patches).toEqual([{ agent_effort: 'low' }]))
    await waitFor(() => expect(useTaskUIStore.getState().lastAgentEffort).toBe('low'))
  })

  it('sends agent_effort null when "Default" is chosen', async () => {
    const task = opusTask()
    const patches = capturePatches(task)
    const user = userEvent.setup()
    renderWithProviders(<AgentModelSelector task={task} />)

    await chooseOption(user, 'Effort', 'Default (High)')

    await waitFor(() => expect(patches).toEqual([{ agent_effort: null }]))
  })

  it('resets effort when the new model does not support it', async () => {
    const task = opusTask()
    const patches = capturePatches(task)
    const user = userEvent.setup()
    renderWithProviders(<AgentModelSelector task={task} />)

    await chooseOption(user, 'Model', /Claude Sonnet 4\.5/)

    await waitFor(() =>
      expect(patches).toEqual([{ agent_model: 'claude-sonnet-4-5', agent_effort: null }])
    )
  })

  it('keeps effort when the new model supports it', async () => {
    const task = opusTask({ agent_effort: 'high' })
    const patches = capturePatches(task)
    const user = userEvent.setup()
    renderWithProviders(<AgentModelSelector task={task} />)

    await chooseOption(user, 'Model', /Claude Sonnet 4\.5/)

    await waitFor(() =>
      expect(patches).toEqual([{ agent_model: 'claude-sonnet-4-5', agent_effort: 'high' }])
    )
  })

  it('switches to the model and effort last used with that agent', async () => {
    const task = opusTask({ agent_type: 'gemini', agent_model: 'gemini-2.5-pro', agent_effort: null })
    useTaskUIStore.setState({
      lastAgentChoices: { 'claude-code': { model: 'claude-sonnet-4-5', effort: 'high' } },
    })
    const patches = capturePatches(task)
    const user = userEvent.setup()
    renderWithProviders(<AgentModelSelector task={task} />)

    await chooseOption(user, 'Agent', /^Claude Code$/)

    // Not Opus, the first model of Claude Code
    await waitFor(() =>
      expect(patches).toEqual([
        { agent_type: 'claude-code', agent_model: 'claude-sonnet-4-5', agent_effort: 'high' },
      ])
    )
  })

  it('switches to the first model when nothing is remembered for that agent', async () => {
    const task = opusTask({ agent_type: 'gemini', agent_model: 'gemini-2.5-pro', agent_effort: null })
    const patches = capturePatches(task)
    const user = userEvent.setup()
    renderWithProviders(<AgentModelSelector task={task} />)

    await chooseOption(user, 'Agent', /^Claude Code$/)

    await waitFor(() =>
      expect(patches).toEqual([
        { agent_type: 'claude-code', agent_model: 'claude-opus-4-5', agent_effort: null },
      ])
    )
  })

  it('remembers a model change for its own agent', async () => {
    const task = opusTask()
    capturePatches(task)
    const user = userEvent.setup()
    renderWithProviders(<AgentModelSelector task={task} />)

    await chooseOption(user, 'Model', /Claude Sonnet 4\.5/)

    await waitFor(() =>
      expect(useTaskUIStore.getState().lastAgentChoices).toEqual({
        'claude-code': { model: 'claude-sonnet-4-5', effort: null },
      })
    )
  })

  it('clears model and effort when switching to the default agent', async () => {
    const task = opusTask()
    const patches = capturePatches(task)
    const user = userEvent.setup()
    renderWithProviders(<AgentModelSelector task={task} />)

    await chooseOption(user, 'Agent', /^Default/)

    await waitFor(() =>
      expect(patches).toEqual([{ agent_type: null, agent_model: null, agent_effort: null }])
    )
  })

  it('hides the Effort select for a model without levels and no stored effort', () => {
    renderWithProviders(
      <AgentModelSelector task={opusTask({ agent_model: 'claude-haiku-4-5', agent_effort: null })} />
    )

    expect(screen.getByLabelText('Model')).toHaveTextContent('Claude Haiku 4.5')
    expect(screen.queryByLabelText('Effort')).not.toBeInTheDocument()
  })

  it('keeps a stored effort visible (and resettable) when the model has no levels', () => {
    renderWithProviders(
      <AgentModelSelector task={opusTask({ agent_model: 'claude-haiku-4-5', agent_effort: 'high' })} />
    )

    expect(screen.getByLabelText('Effort')).toHaveTextContent('High')
  })

  it('shows the raw stored model id when it is not in the model list', () => {
    renderWithProviders(
      <AgentModelSelector task={opusTask({ agent_model: 'claude-3-opus-legacy', agent_effort: null })} />
    )

    expect(screen.getByLabelText('Model')).toHaveTextContent('claude-3-opus-legacy')
  })

  it('shows the raw stored model id in the compact variant too', () => {
    renderWithProviders(
      <AgentModelSelector
        task={opusTask({ agent_model: 'claude-3-opus-legacy', agent_effort: null })}
        variant="compact"
      />
    )

    expect(screen.getByLabelText('Model')).toHaveTextContent('claude-3-opus-legacy')
  })

  it('shows the agent name when the stored agent is no longer installed', () => {
    detectedAgentsMock.current = [GEMINI]
    renderWithProviders(<AgentModelSelector task={opusTask()} variant="compact" />)

    expect(screen.getByLabelText('Agent')).toHaveTextContent('Claude Code')
    expect(screen.getByLabelText('Model')).toHaveTextContent('claude-opus-4-5')
  })

  it('renders the Effort select in the compact variant', () => {
    renderWithProviders(<AgentModelSelector task={opusTask()} variant="compact" />)

    expect(screen.getByLabelText('Effort')).toHaveTextContent('Max')
  })

  it('opens the compact Agent list anchored to its trigger so every option is visible', async () => {
    const user = userEvent.setup()
    renderWithProviders(<AgentModelSelector task={opusTask()} variant="compact" />)

    await user.click(screen.getByLabelText('Agent'))
    const listbox = await screen.findByRole('listbox')

    // `popper` placement sets data-side and keeps the list inside the viewport;
    // the default item-aligned placement could open it clipped behind a scroll arrow.
    expect(listbox).toHaveAttribute('data-side')
  })

  it('shows the agent notice for the selected agent', () => {
    renderWithProviders(
      <AgentModelSelector
        task={opusTask({ agent_type: 'gemini', agent_model: 'gemini-2.5-pro', agent_effort: null })}
        variant="compact"
      />
    )

    expect(screen.getByText(GEMINI.notice!)).toBeInTheDocument()
    expect(screen.getByLabelText('Agent')).toHaveAccessibleDescription(GEMINI.notice!)
  })

  describe('agents that cannot run tasks', () => {
    /** The option labels of the open Agent select. */
    async function agentOptions(user: User) {
      await user.click(screen.getByLabelText('Agent'))
      const listbox = await screen.findByRole('listbox')
      return within(listbox)
        .getAllByRole('option')
        .map((option) => option.textContent?.trim())
    }

    it('does not offer OpenRouter', async () => {
      detectedAgentsMock.current = [CLAUDE, OPENROUTER, GEMINI]
      const user = userEvent.setup()
      renderWithProviders(<AgentModelSelector task={opusTask()} variant="compact" />)

      expect(await agentOptions(user)).toEqual(['Default (Claude Code)', 'Claude Code', 'Gemini'])
    })

    it('shows a stored OpenRouter as unable to run the task, and switching fixes it', async () => {
      detectedAgentsMock.current = [CLAUDE, OPENROUTER]
      const task = createMockTask({
        status: 'failed',
        agent_type: 'openrouter',
        agent_model: null,
        agent_effort: null,
      })
      const patches = capturePatches(task)
      const user = userEvent.setup()
      renderWithProviders(<AgentModelSelector task={task} variant="compact" />)

      expect(screen.getByLabelText('Agent')).toHaveTextContent('OpenRouter')
      expect(await agentOptions(user)).toEqual(['Default (Claude Code)', 'Claude Code', 'OpenRouter'])
      const listbox = screen.getByRole('listbox')
      expect(within(listbox).getByText("Can't run tasks")).toBeInTheDocument()
      expect(within(listbox).queryByText('Not installed')).not.toBeInTheDocument()

      await user.click(within(listbox).getByRole('option', { name: 'Claude Code' }))

      await waitFor(() =>
        expect(patches).toEqual([
          { agent_type: 'claude-code', agent_model: 'claude-opus-4-5', agent_effort: null },
        ])
      )
    })

    it('names Claude Code as the default when the default agent in Settings is OpenRouter, as the server runs it', async () => {
      settingsMock.defaultAgentType = 'openrouter'
      detectedAgentsMock.current = [CLAUDE, OPENROUTER]
      const user = userEvent.setup()
      renderWithProviders(<AgentModelSelector task={opusTask()} variant="compact" />)

      const labels = await agentOptions(user)

      expect(labels.some((label) => label?.includes('OpenRouter'))).toBe(false)
      expect(labels).toEqual(['Default (Claude Code)', 'Claude Code'])
    })
  })

  describe('the default agent', () => {
    it('is Claude Code when Settings has none, as the server runs it', async () => {
      settingsMock.defaultAgentType = null
      const user = userEvent.setup()
      renderWithProviders(<AgentModelSelector task={opusTask()} variant="compact" />)

      await user.click(screen.getByLabelText('Agent'))
      const listbox = await screen.findByRole('listbox')

      expect(within(listbox).getAllByRole('option')[0]).toHaveTextContent('Default (Claude Code)')
    })

    it('is named in the read-only label of a task that ran with it', () => {
      settingsMock.defaultAgentType = 'gemini'
      renderWithProviders(
        <AgentModelSelector
          task={createMockTask({ status: 'done', agent_type: null, agent_model: null, agent_effort: null })}
          variant="compact"
        />
      )

      expect(screen.getByText('Default (Gemini)')).toBeInTheDocument()
    })

    it('says nothing for a task on Default when the default agent can run', () => {
      settingsMock.defaultAgentType = 'gemini'
      renderWithProviders(
        <AgentModelSelector
          task={createMockTask({ status: 'draft', agent_type: null, agent_model: null, agent_effort: null })}
          variant="compact"
        />
      )

      expect(screen.getByLabelText('Agent')).toHaveTextContent('Default (Gemini)')
      expect(screen.queryByText(/Choose another agent/)).not.toBeInTheDocument()
    })
  })

  describe('agents that are not installed or not set up', () => {
    it('lists them disabled, with the reason and where to fix it', async () => {
      detectedAgentsMock.current = [CLAUDE, MINIMAX_NO_KEY, CODEX_LOGGED_OUT, COPILOT_NOT_INSTALLED]
      const user = userEvent.setup()
      renderWithProviders(<AgentModelSelector task={opusTask()} variant="compact" />)

      await user.click(screen.getByLabelText('Agent'))
      const listbox = await screen.findByRole('listbox')
      const option = (name: RegExp) => within(listbox).getByRole('option', { name })

      expect(within(listbox).getAllByRole('option')).toHaveLength(5)
      expect(option(/^Default/)).not.toHaveAttribute('aria-disabled')
      expect(option(/^Claude Code$/)).not.toHaveAttribute('aria-disabled')

      expect(option(/MiniMax/)).toHaveAttribute('aria-disabled', 'true')
      expect(option(/MiniMax/)).toHaveTextContent('Not configured · Settings → Connections')
      expect(option(/Codex/)).toHaveAttribute('aria-disabled', 'true')
      expect(option(/Codex/)).toHaveTextContent('Not configured · Log in to its CLI')
      expect(option(/Copilot/)).toHaveAttribute('aria-disabled', 'true')
      expect(option(/Copilot/)).toHaveTextContent('Not installed')
    })

    it('shows a stored agent that is not set up with the reason, and switching fixes it', async () => {
      detectedAgentsMock.current = [CLAUDE, MINIMAX_NO_KEY]
      const task = createMockTask({
        status: 'failed',
        agent_type: 'minimax',
        agent_model: 'MiniMax-M2',
        agent_effort: null,
      })
      const patches = capturePatches(task)
      const user = userEvent.setup()
      renderWithProviders(<AgentModelSelector task={task} variant="compact" />)

      const reason = "MiniMax: Not configured · Settings → Connections. Choose another agent to run this task."
      const agentTrigger = screen.getByLabelText('Agent')
      // The trigger names the agent; the reason is under it
      expect(agentTrigger).toHaveTextContent('MiniMax')
      expect(agentTrigger).not.toHaveTextContent('Not configured')
      expect(screen.getByText(reason)).toBeInTheDocument()
      expect(agentTrigger).toHaveAccessibleDescription(reason)
      // Its models are known, so the stored one is not shown as missing
      expect(screen.getByLabelText('Model')).toHaveTextContent('MiniMax M2')

      await chooseOption(user, 'Agent', /^Claude Code$/)

      await waitFor(() =>
        expect(patches).toEqual([
          { agent_type: 'claude-code', agent_model: 'claude-opus-4-5', agent_effort: null },
        ])
      )
    })

    it('shows the reason for a stored agent that is not installed', () => {
      detectedAgentsMock.current = [CLAUDE, COPILOT_NOT_INSTALLED]
      renderWithProviders(
        <AgentModelSelector
          task={createMockTask({ status: 'draft', agent_type: 'copilot', agent_model: null, agent_effort: null })}
        />
      )

      expect(screen.getByLabelText('Agent')).toHaveAccessibleDescription(
        'GitHub Copilot: Not installed. Choose another agent to run this task.'
      )
    })

    it('names the default agent in Settings when it is not set up, as the server runs it, and disables it', async () => {
      settingsMock.defaultAgentType = 'minimax'
      detectedAgentsMock.current = [CLAUDE, MINIMAX_NO_KEY]
      const user = userEvent.setup()
      renderWithProviders(<AgentModelSelector task={opusTask()} variant="compact" />)

      await user.click(screen.getByLabelText('Agent'))
      const listbox = await screen.findByRole('listbox')
      const defaultOption = within(listbox).getAllByRole('option')[0]

      expect(defaultOption).toHaveTextContent('Default (MiniMax)')
      expect(defaultOption).toHaveTextContent('Not configured · Settings → Connections')
      expect(defaultOption).toHaveAttribute('aria-disabled', 'true')
    })

    it('warns when a task on Default would run a default agent that is not set up', () => {
      settingsMock.defaultAgentType = 'codex'
      detectedAgentsMock.current = [CLAUDE, CODEX_LOGGED_OUT]
      renderWithProviders(
        <AgentModelSelector
          task={createMockTask({ status: 'failed', agent_type: null, agent_model: null, agent_effort: null })}
          variant="compact"
        />
      )

      const agentTrigger = screen.getByLabelText('Agent')
      expect(agentTrigger).toHaveTextContent('Default (Codex)')
      expect(agentTrigger).not.toHaveTextContent('Not configured')
      expect(agentTrigger).toHaveAccessibleDescription(
        'Codex, the default agent in Settings: Not configured · Log in to its CLI. Choose another agent to run this task.'
      )
    })

    it('warns when the default agent in Settings is not detected at all', () => {
      settingsMock.defaultAgentType = 'copilot'
      detectedAgentsMock.current = [CLAUDE]
      renderWithProviders(
        <AgentModelSelector
          task={createMockTask({ status: 'draft', agent_type: null, agent_model: null, agent_effort: null })}
        />
      )

      expect(screen.getByLabelText('Agent')).toHaveAccessibleDescription(
        'GitHub Copilot, the default agent in Settings: Not installed. Choose another agent to run this task.'
      )
    })

    it('says nothing for a stored agent that can run', () => {
      detectedAgentsMock.current = [CLAUDE, MINIMAX_NO_KEY]
      renderWithProviders(<AgentModelSelector task={opusTask()} variant="compact" />)

      expect(screen.queryByText(/Choose another agent/)).not.toBeInTheDocument()
    })
  })

  it('appends the effort to the read-only label', () => {
    renderWithProviders(<AgentModelSelector task={opusTask({ status: 'done' })} />)

    expect(screen.getByText(/Claude Code \/ claude-opus-4-5 · Max/)).toBeInTheDocument()
  })

  it('omits the effort from the read-only label when it is Default', () => {
    renderWithProviders(
      <AgentModelSelector task={opusTask({ status: 'done', agent_effort: null })} variant="compact" />
    )

    const label = screen.getByText(/Claude Code \/ claude-opus-4-5/)
    expect(label.textContent).not.toContain('·')
  })
})
