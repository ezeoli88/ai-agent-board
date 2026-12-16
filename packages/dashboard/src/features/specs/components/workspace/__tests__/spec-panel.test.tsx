import { describe, expect, it, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import { createBriefState, createMockSpec } from '@/test/fixtures'
import { installRadixSelectPolyfills } from '@/test/radix-select-polyfills'
import { createTestQueryClient, renderWithRouterProviders, screen, userEvent, waitFor, within } from '@/test/test-utils'
import { useTaskUIStore } from '@/features/tasks/stores/task-ui-store'
import { specKeys } from '../../../hooks/query-keys'
import type { Spec } from '../../../types'
import { SpecPanel } from '../spec-panel'

vi.mock('sonner', () => ({ toast: { error: vi.fn(), success: vi.fn() } }))

function renderPanel(spec: Spec) {
  server.use(
    http.get('*/api/specs/:id', () => HttpResponse.json(spec)),
    http.get('*/api/specs/:id/attachments', () => HttpResponse.json([])),
  )
  return renderWithRouterProviders(<SpecPanel specId={spec.id} />, {
    routePath: '/specs/$specId',
    initialEntry: `/specs/${spec.id}`,
  })
}

describe('SpecPanel', () => {
  it('shows the title, the status and the stepper', async () => {
    renderPanel(createMockSpec({ title: 'Notifications', status: 'draft' }))

    expect(await screen.findByText('Notifications')).toBeInTheDocument()
    expect(screen.getByText('Draft')).toBeInTheDocument()
    expect(screen.getByRole('list', { name: 'Spec progress' })).toBeInTheDocument()
  })

  // In a narrow panel the title used to run under the badge: it keeps some width,
  // breaks long words, and sends the badge and the buttons to the next line.
  it('keeps the title apart from the badge and the buttons', async () => {
    renderPanel(createMockSpec({ title: 'packages/server-rs/src/services/checkout_merge.rs', status: 'draft' }))

    const title = (await screen.findByText(/checkout_merge/)).closest('.basis-60')
    expect(title).toHaveClass('min-w-0', 'grow', 'wrap-anywhere')
    expect(title?.parentElement).toHaveClass('flex-wrap')
    expect(title?.nextElementSibling).toContainElement(screen.getByText('Draft'))
  })

  it('shows the refine stage for a spec in refine', async () => {
    renderPanel(createMockSpec({ status: 'draft' }))

    expect(await screen.findByRole('button', { name: 'Clarify idea' })).toBeInTheDocument()
  })

  it('shows the generate stage for a spec in generate', async () => {
    renderPanel(
      createMockSpec({ stage: 'generate', status: 'ready', brief: '# Brief', brief_confirmed_at: '2026-12-11T10:00:00Z' }),
    )

    expect(await screen.findByText('Ready to write the spec')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Write spec' })).toBeInTheDocument()
  })

  it('shows the validate stage for a spec in validate', async () => {
    renderPanel(
      createMockSpec({
        stage: 'validate',
        status: 'ready',
        brief: '# Brief',
        brief_confirmed_at: '2026-12-11T10:00:00Z',
        draft_spec: '# Spec',
      }),
    )

    expect(await screen.findByText('Spec document')).toBeInTheDocument()
    expect(screen.getByText('Tasks (0)')).toBeInTheDocument()
  })

  it.each(['refine', 'generate', 'validate'] as const)('shows the same Running badge in stage %s', async (stage) => {
    renderPanel(createMockSpec({ stage, status: 'generating', brief: '# Brief' }))
    expect(await screen.findByText('Running')).toBeInTheDocument()
  })

  describe('the tab that shows where only one pane fits', () => {
    const asking = createMockSpec({
      status: 'ready',
      refine_messages: [{ role: 'agent', content: 'Q?', at: '2026-12-11T09:00:00Z' }],
    })
    const briefReady: Spec = {
      ...asking,
      refine_messages: [...asking.refine_messages, { role: 'user', content: 'A', at: '2026-12-11T09:01:00Z' }],
      brief: '# Brief',
      brief_state: createBriefState(),
    }
    const generated: Spec = {
      ...briefReady,
      stage: 'validate',
      brief_confirmed_at: '2026-12-11T10:00:00Z',
      draft_spec: '# Spec',
    }
    const selectedTab = async () => screen.findByRole('tab', { selected: true })

    it.each<[string, Spec, string]>([
      ['the chat while the agent asks', asking, 'Chat'],
      ['the brief when it is ready', briefReady, 'Brief Ready'],
      ['the chat, with the log, while the agent reworks the brief', { ...briefReady, status: 'generating' }, 'Chat'],
      ['the chat, with Retry, when that run failed', { ...briefReady, status: 'failed' }, 'Chat'],
      ['the spec while it is written', { ...generated, stage: 'generate', status: 'generating' }, 'Spec'],
      ['the spec when it is checked', generated, 'Spec Your turn'],
    ])('is %s', async (_, spec, tab) => {
      renderPanel(spec)
      expect(await selectedTab()).toHaveAccessibleName(tab)
    })

    it('is still the chat when the brief arrives', async () => {
      const { queryClient } = renderPanel(asking)
      expect(await selectedTab()).toHaveAccessibleName('Chat')

      server.use(http.get('*/api/specs/:id', () => HttpResponse.json(briefReady)))
      await queryClient.invalidateQueries({ queryKey: specKeys.detail('spec-1') })
      expect(await screen.findByRole('tab', { name: 'Brief Ready' })).toBeInTheDocument()
      expect(await selectedTab()).toHaveAccessibleName('Chat')
    })

    // The user left this spec while the agent was working, and comes back to it.
    it('follows the spec from the server when the one in the cache is out of date', async () => {
      const queryClient = createTestQueryClient()
      queryClient.setQueryData(specKeys.detail('spec-1'), { ...asking, status: 'generating' })
      server.use(
        http.get('*/api/specs/:id', () => HttpResponse.json(briefReady)),
        http.get('*/api/specs/:id/attachments', () => HttpResponse.json([])),
      )
      renderWithRouterProviders(<SpecPanel specId="spec-1" />, {
        queryClient,
        routePath: '/specs/$specId',
        initialEntry: '/specs/spec-1',
      })
      expect(await selectedTab()).toHaveAccessibleName('Chat')
      await waitFor(async () => expect(await selectedTab()).toHaveAccessibleName('Brief Ready'))
    })

    it('is still the chat when a change asked there takes the spec back to Write spec', async () => {
      const user = userEvent.setup()
      const { queryClient } = renderPanel(generated)
      await user.click(await screen.findByRole('tab', { name: 'Chat' }))

      const rewriting: Spec = { ...generated, stage: 'generate', status: 'generating' }
      server.use(http.get('*/api/specs/:id', () => HttpResponse.json(rewriting)))
      await queryClient.invalidateQueries({ queryKey: specKeys.detail('spec-1') })
      expect(await screen.findByText('Writing the spec and its tasks…')).toBeInTheDocument()
      expect(await selectedTab()).toHaveAccessibleName('Chat')
    })
  })

  // Absolutely positioned content (what only screen readers get) would otherwise
  // be outside the part that scrolls, and make the whole page scroll.
  it('keeps positioned content inside the part that scrolls', async () => {
    renderPanel(createMockSpec({ status: 'draft' }))
    const panes = (await screen.findByRole('tablist')).closest('.\\@container')
    expect(panes?.parentElement).toHaveClass('relative', 'overflow-y-auto')
  })

  it('a sent spec has no chat and no tabs', async () => {
    renderPanel(createMockSpec({ stage: 'sent', status: 'ready', task_id: 'task-7', final_spec: '# Final document' }))
    expect(await screen.findByRole('heading', { name: 'Final document' })).toBeInTheDocument()
    expect(screen.queryByRole('tab')).not.toBeInTheDocument()
  })

  it('Edit brief reopens the brief', async () => {
    let reopened = false
    server.use(
      http.post('*/api/specs/spec-1/reopen-brief', () => {
        reopened = true
        return HttpResponse.json(createMockSpec())
      }),
    )
    const user = userEvent.setup()
    renderPanel(
      createMockSpec({
        stage: 'generate',
        status: 'ready',
        brief: '# Brief',
        brief_confirmed_at: '2026-12-11T10:00:00Z',
      }),
    )

    await user.click(await screen.findByRole('button', { name: 'Edit brief' }))
    const dialog = await screen.findByRole('alertdialog')
    await user.click(within(dialog).getByRole('button', { name: 'Edit brief' }))

    await waitFor(() => expect(reopened).toBe(true))
  })

  it('a sent legacy spec shows its document and opens its task', async () => {
    const user = userEvent.setup()
    renderPanel(
      createMockSpec({
        stage: 'sent',
        status: 'ready',
        task_id: 'task-7',
        draft_spec: '# Draft',
        final_spec: '# Final document',
      }),
    )

    // final_spec (the user's edit) wins over the agent's draft.
    expect(await screen.findByRole('heading', { name: 'Final document' })).toBeInTheDocument()
    expect(screen.queryByRole('heading', { name: 'Draft' })).not.toBeInTheDocument()

    await user.click(screen.getByRole('button', { name: 'View task' }))

    expect(useTaskUIStore.getState().drawerTaskId).toBe('task-7')
  })

  it('a sent spec without a linked task says so instead of guessing', async () => {
    renderPanel(createMockSpec({ stage: 'sent', status: 'ready', task_id: null, draft_spec: '# Doc' }))

    expect(await screen.findByText('No task is linked to this spec. It may have been deleted.')).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'View task' })).not.toBeInTheDocument()
  })

  it('shows the spec agent in the header and follows a change', async () => {
    installRadixSelectPolyfills()
    let spec = createMockSpec({ agent_type: 'claude-code', agent_model: 'claude-opus-4-5' })
    const user = userEvent.setup()
    renderPanel(spec)
    server.use(
      http.get('*/api/setup/agents', () =>
        HttpResponse.json({
          agents: [
            { id: 'codex', name: 'Codex', installed: true, version: null, authenticated: true, models: [{ id: 'gpt-5-codex', name: 'GPT-5 Codex' }] },
          ],
        }),
      ),
      http.get('*/api/specs/:id', () => HttpResponse.json(spec)),
      http.patch('*/api/specs/:id', async ({ request }) => {
        spec = { ...spec, ...((await request.json()) as Partial<Spec>) }
        return HttpResponse.json(spec)
      }),
    )

    await user.click(await screen.findByRole('button', { name: 'Change agent: Claude Code / claude-opus-4-5' }))
    await screen.findByLabelText('Agent')
    await user.click(screen.getByRole('button', { name: 'Save' }))

    expect(await screen.findByRole('button', { name: 'Change agent: Codex / gpt-5-codex' })).toBeEnabled()
  })

  it('locks the agent while one runs', async () => {
    renderPanel(createMockSpec({ status: 'generating' }))

    expect(await screen.findByRole('button', { name: 'Change agent: Claude Code' })).toBeDisabled()
  })

  it('shows a not-found state when the spec does not exist', async () => {
    server.use(
      http.get('*/api/specs/:id', () => HttpResponse.json({ message: 'Spec not found' }, { status: 404 })),
    )
    renderWithRouterProviders(<SpecPanel specId="gone" />, {
      routePath: '/specs/$specId',
      initialEntry: '/specs/gone',
    })

    expect(await screen.findByText('Spec not found')).toBeInTheDocument()
  })
})
