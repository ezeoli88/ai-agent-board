import { File as NodeFile } from 'node:buffer'
import { createMockSpec } from '@/test/fixtures'
import { describe, it, expect, vi, beforeAll, beforeEach, afterEach } from 'vitest'
import { screen, waitFor, within } from '@/test/test-utils'
import { renderWithRouterProviders, userEvent } from '@/test/test-utils'
import { http, HttpResponse } from 'msw'
import { toast } from 'sonner'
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

const MINIMAX: DetectedAgent = {
  id: 'minimax',
  name: 'MiniMax',
  installed: true,
  version: null,
  authenticated: true,
  models: [{ id: 'MiniMax-M2', name: 'MiniMax M2' }],
}

// Each test sets the detected agents it needs.
const detected = vi.hoisted(() => ({ agents: [] as DetectedAgent[] }))

vi.mock('@/features/setup/hooks/use-detected-agents', () => ({
  useDetectedAgents: () => ({ data: detected.agents, isLoading: false, isError: false }),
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
      return HttpResponse.json(createMockSpec({ agent_model: 'claude-opus-4-5' }))
    }),
    http.post('*/api/specs/:id/refine', () => HttpResponse.json({ status: 'generating' }))
  )
  return captured
}

/** jsdom's FormData is not accepted by Node's fetch; see api-client-formdata.test.ts. */
async function useNodeFormData() {
  const parsed = await new Response('a=b', {
    headers: { 'content-type': 'application/x-www-form-urlencoded' },
  }).formData()
  vi.stubGlobal('FormData', Object.getPrototypeOf(parsed).constructor)
}

function renderDialog() {
  return renderWithRouterProviders(<CreateSpecDialog />, {
    routePath: '/specs',
    initialEntry: '/specs',
  })
}

type User = ReturnType<typeof userEvent.setup>

async function chooseOption(user: User, label: string, option: string | RegExp) {
  await user.click(screen.getByLabelText(label))
  const listbox = await screen.findByRole('listbox')
  await user.click(within(listbox).getByRole('option', { name: option }))
}

async function fillIdea(user: User) {
  await user.type(await screen.findByLabelText('What do you want to build?'), 'Notification system')
}

async function fillAndSubmit(user: User) {
  await fillIdea(user)
  await user.click(screen.getByRole('button', { name: 'Clarify idea' }))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

describe('CreateSpecDialog', () => {
  beforeAll(() => {
    installRadixSelectPolyfills()
  })

  beforeEach(() => {
    vi.mocked(toast.error).mockClear()
    detected.agents = [CLAUDE]
    useSpecUIStore.setState({ isCreateModalOpen: true })
    useRepoStore.setState({ selectedRepoId: 'repo-1' })
  })

  afterEach(() => vi.unstubAllGlobals())

  describe('agent effort', () => {
    it('sends the chosen agent_effort and remembers the agent choice', async () => {
      const captured = captureCreateSpecPayload()
      const user = userEvent.setup()
      renderDialog()

      expect(await screen.findByLabelText('Effort')).toHaveTextContent('Default (High)')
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
      renderDialog()

      expect(await screen.findByLabelText('Model')).toHaveTextContent('Claude Sonnet 4.5')
      expect(screen.getByLabelText('Effort')).toHaveTextContent('Default (Medium)')

      await fillAndSubmit(user)

      await waitFor(() => expect(captured.body).not.toBeNull())
      expect(captured.body).toMatchObject({ agent_model: 'claude-sonnet-4-5', agent_effort: null })
    })
  })

  describe('spec-only agents', () => {
    it('does not offer MiniMax', async () => {
      detected.agents = [CLAUDE, MINIMAX]
      const user = userEvent.setup()
      renderDialog()

      await user.click(await screen.findByLabelText('Agent'))
      const listbox = await screen.findByRole('listbox')

      expect(within(listbox).getByRole('option', { name: /Claude Code/ })).toBeInTheDocument()
      expect(within(listbox).queryByRole('option', { name: /MiniMax/ })).not.toBeInTheDocument()
    })

    it('a remembered MiniMax choice self-heals to the first allowed agent', async () => {
      detected.agents = [CLAUDE, MINIMAX]
      useTaskUIStore.setState({
        lastAgentType: 'minimax',
        lastAgentModel: 'MiniMax-M2',
        lastAgentEffort: null,
      })
      const captured = captureCreateSpecPayload()
      const user = userEvent.setup()
      renderDialog()

      await fillAndSubmit(user)

      await waitFor(() => expect(captured.body).not.toBeNull())
      expect(captured.body).toMatchObject({ agent_type: 'claude-code' })
    })
  })

  describe('attachments and submit', () => {
    it('creates the spec, uploads its files, starts refining and opens the spec', async () => {
      const calls: string[] = []
      let uploaded: string[] = []
      server.use(
        http.post('*/api/specs', () => {
          calls.push('create')
          return HttpResponse.json(createMockSpec({ id: 'spec-42' }))
        }),
        http.post('*/api/specs/:id/attachments', async ({ request, params }) => {
          calls.push(`upload:${params.id}`)
          const raw = await request.text()
          uploaded = [...raw.matchAll(/name="file"; filename="([^"]+)"/g)].map((m) => m[1])
          return HttpResponse.json([], { status: 201 })
        }),
        http.post('*/api/specs/:id/refine', ({ params }) => {
          calls.push(`refine:${params.id}`)
          return HttpResponse.json({ status: 'generating' })
        })
      )
      await useNodeFormData()
      const user = userEvent.setup()
      const { router } = renderDialog()

      await fillIdea(user)
      await user.upload(
        screen.getByLabelText('Attachments'),
        new NodeFile(['hi'], 'notes.md') as unknown as File
      )
      expect(screen.getByText('notes.md')).toBeInTheDocument()
      await user.click(screen.getByRole('button', { name: 'Clarify idea' }))

      await waitFor(() => expect(router.state.location.pathname).toBe('/specs/spec-42'))
      expect(calls).toEqual(['create', 'upload:spec-42', 'refine:spec-42'])
      expect(uploaded).toEqual(['notes.md'])
      expect(useSpecUIStore.getState().isCreateModalOpen).toBe(false)
    })

    it('without files it creates, starts refining and opens the spec (no upload)', async () => {
      const calls: string[] = []
      server.use(
        http.post('*/api/specs', () => {
          calls.push('create')
          return HttpResponse.json(createMockSpec({ id: 'spec-7' }))
        }),
        http.post('*/api/specs/:id/attachments', () => {
          calls.push('upload')
          return HttpResponse.json([], { status: 201 })
        }),
        http.post('*/api/specs/:id/refine', () => {
          calls.push('refine')
          return HttpResponse.json({ status: 'generating' })
        })
      )
      const user = userEvent.setup()
      const { router } = renderDialog()

      await fillAndSubmit(user)

      await waitFor(() => expect(router.state.location.pathname).toBe('/specs/spec-7'))
      expect(calls).toEqual(['create', 'refine'])
    })

    it('a failed upload still opens the spec and names the files that failed', async () => {
      vi.spyOn(console, 'error').mockImplementation(() => {})
      const calls: string[] = []
      server.use(
        http.post('*/api/specs', () => {
          calls.push('create')
          return HttpResponse.json(createMockSpec({ id: 'spec-9' }))
        }),
        http.post('*/api/specs/:id/attachments', () => {
          calls.push('upload')
          return HttpResponse.json({ message: 'Disk full' }, { status: 500 })
        }),
        http.post('*/api/specs/:id/refine', () => {
          calls.push('refine')
          return HttpResponse.json({ status: 'generating' })
        })
      )
      await useNodeFormData()
      const user = userEvent.setup()
      const { router } = renderDialog()

      await fillIdea(user)
      await user.upload(screen.getByLabelText('Attachments'), [
        new NodeFile(['a'], 'notes.md') as unknown as File,
        new NodeFile(['b'], 'mock.png') as unknown as File,
      ])
      await user.click(screen.getByRole('button', { name: 'Clarify idea' }))

      await waitFor(() => expect(router.state.location.pathname).toBe('/specs/spec-9'))
      expect(toast.error).toHaveBeenCalledWith(
        expect.stringContaining('notes.md, mock.png'),
        { description: 'Disk full. Add them again from Attachments, then click Clarify idea.' }
      )
      // The agent must read the files on its first turn, so refining waits
      // until the user adds them again from the spec.
      expect(calls).toEqual(['create', 'upload'])
    })

    it('rejects a disallowed file before submit, with a toast naming it', async () => {
      const user = userEvent.setup({ applyAccept: false })
      renderDialog()

      await fillIdea(user)
      await user.upload(screen.getByLabelText('Attachments'), new File(['x'], 'run.exe'))

      expect(toast.error).toHaveBeenCalledTimes(1)
      expect(toast.error).toHaveBeenCalledWith(expect.stringContaining('run.exe: file type not allowed'))
      expect(screen.queryByText('run.exe')).not.toBeInTheDocument()
    })

    it('a picked file can be removed before submit', async () => {
      const user = userEvent.setup()
      renderDialog()

      await fillIdea(user)
      await user.upload(screen.getByLabelText('Attachments'), new File(['x'], 'notes.md'))
      await user.click(screen.getByRole('button', { name: 'Remove notes.md' }))

      expect(screen.queryByText('notes.md')).not.toBeInTheDocument()
    })
  })
})
