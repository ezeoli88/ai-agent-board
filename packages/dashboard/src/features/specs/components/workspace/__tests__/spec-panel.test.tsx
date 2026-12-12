import { beforeAll, describe, expect, it, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import { createMockSpec } from '@/test/fixtures'
import { renderWithRouterProviders, screen, userEvent, waitFor, within } from '@/test/test-utils'
import { useTaskUIStore } from '@/features/tasks/stores/task-ui-store'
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
  beforeAll(() => {
    Element.prototype.scrollIntoView = vi.fn()
  })

  it('shows the title, the status and the stepper', async () => {
    renderPanel(createMockSpec({ title: 'Notifications', status: 'draft' }))

    expect(await screen.findByText('Notifications')).toBeInTheDocument()
    expect(screen.getByText('Draft')).toBeInTheDocument()
    expect(screen.getByRole('list', { name: 'Spec progress' })).toBeInTheDocument()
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
