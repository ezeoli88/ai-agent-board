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

const detectedAgentsMock = vi.hoisted(() => ({ current: [] as DetectedAgent[] }))

vi.mock('@/features/setup/hooks/use-detected-agents', () => ({
  useDetectedAgents: () => ({
    data: detectedAgentsMock.current,
    isLoading: false,
    isError: false,
  }),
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
