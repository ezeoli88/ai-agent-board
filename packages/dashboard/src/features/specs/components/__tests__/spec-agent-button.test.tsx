import { createMockSpec } from '@/test/fixtures'
import { describe, it, expect, vi, beforeAll, beforeEach } from 'vitest'
import { renderWithProviders, screen, userEvent, waitFor, within } from '@/test/test-utils'
import { http, HttpResponse } from 'msw'
import { toast } from 'sonner'
import { server } from '@/test/msw-server'
import { installRadixSelectPolyfills } from '@/test/radix-select-polyfills'
import type { DetectedAgent } from '@dash-agent/shared'
import { useTaskUIStore } from '@/features/tasks/stores/task-ui-store'
import type { Spec } from '../../types'
import { SpecAgentButton } from '../spec-agent-button'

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

const CODEX: DetectedAgent = {
  id: 'codex',
  name: 'Codex',
  installed: true,
  version: '1.0.0',
  authenticated: true,
  models: [
    { id: 'gpt-5-codex', name: 'GPT-5 Codex', effort_levels: ['low', 'medium', 'high'], default_effort: 'medium' },
    { id: 'gpt-5-mini', name: 'GPT-5 Mini' },
  ],
}

const MINIMAX: DetectedAgent = {
  id: 'minimax',
  name: 'MiniMax',
  installed: true,
  version: null,
  authenticated: true,
  models: [{ id: 'MiniMax-M2', name: 'MiniMax M2' }],
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

function mockAgents(agents: DetectedAgent[]) {
  server.use(http.get('*/api/setup/agents', () => HttpResponse.json({ agents })))
}

/** Records the body of every PATCH /api/specs/:id. */
function capturePatches() {
  const patches: unknown[] = []
  server.use(
    http.patch('*/api/specs/:id', async ({ request }) => {
      patches.push(await request.json())
      return HttpResponse.json(createMockSpec())
    })
  )
  return patches
}

/** A response the test releases when it is done checking the in-flight state. */
function createGate() {
  let release = () => {}
  const opened = new Promise<void>((resolve) => {
    release = resolve
  })
  return { opened, release: () => release() }
}

function buildSpec(overrides: Partial<Spec> = {}): Spec {
  return createMockSpec({
    agent_type: 'claude-code',
    agent_model: 'claude-sonnet-4-5',
    agent_effort: 'high',
    ...overrides,
  })
}

type User = ReturnType<typeof userEvent.setup>

async function openDialog(user: User) {
  await user.click(screen.getByRole('button', { name: /^Change agent/ }))
  return screen.findByRole('dialog', { name: 'Change agent' })
}

async function chooseOption(user: User, label: string, option: string | RegExp) {
  await user.click(await screen.findByLabelText(label))
  const listbox = await screen.findByRole('listbox')
  await user.click(within(listbox).getByRole('option', { name: option }))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

describe('SpecAgentButton', () => {
  beforeAll(() => {
    installRadixSelectPolyfills()
  })

  beforeEach(() => {
    vi.clearAllMocks()
    mockAgents([CLAUDE, CODEX, MINIMAX])
  })

  describe('header label', () => {
    it('shows the agent, model and effort, in full for screen readers and on hover', () => {
      renderWithProviders(<SpecAgentButton spec={buildSpec()} />)

      const label = 'Claude Code / claude-sonnet-4-5 · High'
      expect(screen.getByRole('button', { name: `Change agent: ${label}` })).toHaveTextContent(label)
      expect(screen.getByTitle(label)).toBeInTheDocument()
    })

    it('shows Claude Code for a spec with no agent', () => {
      renderWithProviders(
        <SpecAgentButton spec={buildSpec({ agent_type: null, agent_model: null, agent_effort: null })} />
      )

      expect(screen.getByRole('button', { name: 'Change agent: Claude Code' })).toBeEnabled()
    })

    it('is disabled while the agent runs', () => {
      renderWithProviders(<SpecAgentButton spec={buildSpec({ status: 'generating' })} />)

      expect(screen.getByRole('button', { name: /^Change agent/ })).toBeDisabled()
    })

    it.each(['sent', 'closed'] as const)('is plain text once the spec is %s', (stage) => {
      renderWithProviders(<SpecAgentButton spec={buildSpec({ stage, status: 'ready' })} />)

      expect(screen.getByText('Claude Code / claude-sonnet-4-5 · High')).toBeInTheDocument()
      expect(screen.queryByRole('button')).not.toBeInTheDocument()
    })
  })

  describe('dialog', () => {
    it("starts from the spec's own values, not from the last agent used elsewhere", async () => {
      useTaskUIStore.setState({ lastAgentType: 'codex', lastAgentModel: 'gpt-5-mini', lastAgentEffort: null })
      const user = userEvent.setup()
      renderWithProviders(<SpecAgentButton spec={buildSpec()} />)

      const dialog = await openDialog(user)

      expect(await within(dialog).findByLabelText('Agent')).toHaveTextContent('Claude Code')
      expect(within(dialog).getByLabelText('Model')).toHaveTextContent('Claude Sonnet 4.5')
      expect(within(dialog).getByLabelText('Effort')).toHaveTextContent('High')
    })

    it('starts from Claude Code for a spec with no agent, even when another one is listed first', async () => {
      mockAgents([CODEX, CLAUDE])
      const user = userEvent.setup()
      renderWithProviders(
        <SpecAgentButton spec={buildSpec({ agent_type: null, agent_model: null, agent_effort: null })} />
      )

      const dialog = await openDialog(user)

      expect(await within(dialog).findByLabelText('Agent')).toHaveTextContent('Claude Code')
    })

    it('does not offer MiniMax', async () => {
      const user = userEvent.setup()
      renderWithProviders(<SpecAgentButton spec={buildSpec()} />)

      await openDialog(user)
      await user.click(await screen.findByLabelText('Agent'))
      const listbox = await screen.findByRole('listbox')

      expect(within(listbox).getByRole('option', { name: /Codex/ })).toBeInTheDocument()
      expect(within(listbox).queryByRole('option', { name: /MiniMax/ })).not.toBeInTheDocument()
    })

    it('lists the models of the chosen agent', async () => {
      const user = userEvent.setup()
      renderWithProviders(<SpecAgentButton spec={buildSpec()} />)

      await openDialog(user)
      await chooseOption(user, 'Agent', /Codex/)

      expect(screen.getByLabelText('Model')).toHaveTextContent('GPT-5 Codex')
      await user.click(screen.getByLabelText('Model'))
      const options = within(await screen.findByRole('listbox')).getAllByRole('option')
      expect(options.map((o) => o.textContent)).toEqual(['GPT-5 Codex', 'GPT-5 Mini'])
    })

    it('saves agent, model and effort in one request, then closes and remembers the choice', async () => {
      const patches = capturePatches()
      const user = userEvent.setup()
      renderWithProviders(<SpecAgentButton spec={buildSpec()} />)

      await openDialog(user)
      await chooseOption(user, 'Agent', /Codex/)
      await chooseOption(user, 'Effort', 'Low')
      await user.click(screen.getByRole('button', { name: 'Save' }))

      await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())
      expect(patches).toEqual([{ agent_type: 'codex', agent_model: 'gpt-5-codex', agent_effort: 'low' }])
      expect(toast.success).toHaveBeenCalledWith('Agent updated')
      expect(useTaskUIStore.getState()).toMatchObject({
        lastAgentType: 'codex',
        lastAgentModel: 'gpt-5-codex',
        lastAgentEffort: 'low',
      })
    })

    it('sends null for the effort and model the chosen agent does not have', async () => {
      mockAgents([CLAUDE, { ...CODEX, models: [] }])
      const patches = capturePatches()
      const user = userEvent.setup()
      renderWithProviders(<SpecAgentButton spec={buildSpec()} />)

      await openDialog(user)
      await chooseOption(user, 'Agent', /Codex/)
      await user.click(screen.getByRole('button', { name: 'Save' }))

      await waitFor(() => expect(patches).toEqual([{ agent_type: 'codex', agent_model: null, agent_effort: null }]))
    })

    it('shows the server error and keeps the dialog and the choice when saving fails', async () => {
      vi.spyOn(console, 'error').mockImplementation(() => {})
      server.use(
        http.patch('*/api/specs/:id', () =>
          HttpResponse.json({ message: 'Coding has already started' }, { status: 409 })
        )
      )
      const user = userEvent.setup()
      renderWithProviders(<SpecAgentButton spec={buildSpec()} />)

      await openDialog(user)
      await chooseOption(user, 'Agent', /Codex/)
      await user.click(screen.getByRole('button', { name: 'Save' }))

      await waitFor(() =>
        expect(toast.error).toHaveBeenCalledWith('Failed to update agent', {
          description: 'Coding has already started',
        })
      )
      expect(screen.getByRole('dialog')).toBeInTheDocument()
      expect(screen.getByLabelText('Agent')).toHaveTextContent('Codex')
      expect(screen.getByRole('button', { name: 'Save' })).toBeEnabled()
      expect(toast.success).not.toHaveBeenCalled()
      expect(useTaskUIStore.getState().lastAgentType).toBeNull()
    })

    it("shows the spec's values again after a cancelled change", async () => {
      const patches = capturePatches()
      const user = userEvent.setup()
      renderWithProviders(<SpecAgentButton spec={buildSpec()} />)

      await openDialog(user)
      await chooseOption(user, 'Agent', /Codex/)
      await user.click(screen.getByRole('button', { name: 'Cancel' }))
      await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())

      await openDialog(user)

      expect(await screen.findByLabelText('Agent')).toHaveTextContent('Claude Code')
      expect(screen.getByLabelText('Model')).toHaveTextContent('Claude Sonnet 4.5')
      expect(patches).toEqual([])
    })

    it('stays open while the save is in flight', async () => {
      const gate = createGate()
      server.use(
        http.patch('*/api/specs/:id', async () => {
          await gate.opened
          return HttpResponse.json(createMockSpec())
        })
      )
      const user = userEvent.setup()
      renderWithProviders(<SpecAgentButton spec={buildSpec()} />)

      await openDialog(user)
      await screen.findByLabelText('Agent')
      await user.click(screen.getByRole('button', { name: 'Save' }))
      expect(await screen.findByRole('button', { name: 'Saving...' })).toBeDisabled()
      await user.keyboard('{Escape}')
      expect(screen.getByRole('dialog')).toBeInTheDocument()

      gate.release()
      await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())
    })

    it('cannot save once a run starts while the dialog is open', async () => {
      const user = userEvent.setup()
      const { rerender } = renderWithProviders(<SpecAgentButton spec={buildSpec()} />)

      await openDialog(user)
      await screen.findByLabelText('Agent')
      expect(screen.getByRole('button', { name: 'Save' })).toBeEnabled()

      rerender(<SpecAgentButton spec={buildSpec({ status: 'generating' })} />)

      expect(screen.getByRole('button', { name: 'Save' })).toBeDisabled()
      expect(screen.getByRole('status')).toHaveTextContent('The agent is running. You can save when it stops.')
    })

    it('cannot save while the agents load', async () => {
      const gate = createGate()
      server.use(
        http.get('*/api/setup/agents', async () => {
          await gate.opened
          return HttpResponse.json({ agents: [CLAUDE] })
        })
      )
      const user = userEvent.setup()
      renderWithProviders(<SpecAgentButton spec={buildSpec()} />)

      await openDialog(user)

      expect(screen.getByRole('button', { name: 'Save' })).toBeDisabled()
      expect(screen.getByRole('status')).toHaveTextContent('Loading agents...')

      gate.release()
      await waitFor(() => expect(screen.getByRole('button', { name: 'Save' })).toBeEnabled())
    })

    it('cannot save when no agent a spec can use is installed', async () => {
      mockAgents([{ ...CLAUDE, installed: false }, MINIMAX])
      const user = userEvent.setup()
      renderWithProviders(<SpecAgentButton spec={buildSpec()} />)

      await openDialog(user)

      expect(await screen.findByText('No agent that can work on specs is installed.')).toBeInTheDocument()
      expect(screen.getByRole('button', { name: 'Save' })).toBeDisabled()
    })

    it('says to set one up when the agents a spec can use are installed but not set up', async () => {
      mockAgents([{ ...CLAUDE, authenticated: false }, { ...CODEX, installed: false, authenticated: false }, MINIMAX])
      const user = userEvent.setup()
      renderWithProviders(<SpecAgentButton spec={buildSpec()} />)

      await openDialog(user)

      expect(
        await screen.findByText('No agent that can work on specs is set up yet. Set one up as the Agent list shows.')
      ).toBeInTheDocument()
      expect(screen.queryByText(/is installed\./)).not.toBeInTheDocument()
      expect(screen.getByRole('button', { name: 'Save' })).toBeDisabled()
    })

    it('says so when the agents fail to load', async () => {
      server.use(http.get('*/api/setup/agents', () => HttpResponse.json({ message: 'Boom' }, { status: 500 })))
      const user = userEvent.setup()
      renderWithProviders(<SpecAgentButton spec={buildSpec()} />)

      await openDialog(user)

      expect(await screen.findByText("Couldn't load the installed agents.")).toBeInTheDocument()
      expect(screen.getByRole('button', { name: 'Save' })).toBeDisabled()
    })
  })
})
