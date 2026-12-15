import { beforeEach, describe, expect, it, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { toast } from 'sonner'
import { server } from '@/test/msw-server'
import { createMockSpec } from '@/test/fixtures'
import { renderWithProviders, screen, userEvent, waitFor } from '@/test/test-utils'
import { useSpec } from '../../../hooks/use-spec'
import { useSpecs } from '../../../hooks/use-specs'
import { useTextEdit } from '../../../hooks/use-text-edit'
import { specText } from '../../../lib/spec-text'
import type { Spec } from '../../../types'
import { GeneratedSpecView } from '../generated-spec-view'

vi.mock('sonner', () => ({ toast: { error: vi.fn(), success: vi.fn() } }))

/** The spec with its edit, which lives in the stage around it. */
function EditableSpec({ spec }: { spec: Spec }) {
  const edit = useTextEdit(specText(spec))
  return <GeneratedSpecView spec={spec} edit={edit} />
}

describe('GeneratedSpecView', () => {
  beforeEach(() => vi.mocked(toast.success).mockClear())

  it('renders final_spec over draft_spec through Markdown', () => {
    renderWithProviders(
      <GeneratedSpecView spec={createMockSpec({ draft_spec: 'draft', final_spec: '## Final **text**' })} />,
    )
    expect(screen.getByText('text').tagName).toBe('STRONG')
    expect(screen.queryByRole('button', { name: 'Edit' })).not.toBeInTheDocument()
  })

  it('saves the edited text and shows the toast', async () => {
    const bodies: unknown[] = []
    server.use(
      http.patch('*/api/specs/spec-1', async ({ request }) => {
        bodies.push(await request.json())
        return HttpResponse.json(createMockSpec({ final_spec: 'New text' }))
      }),
    )
    const user = userEvent.setup()
    renderWithProviders(<EditableSpec spec={createMockSpec({ status: 'ready', final_spec: 'Old' })} />)
    await user.click(screen.getByRole('button', { name: 'Edit' }))
    const textarea = screen.getByRole('textbox')
    await user.clear(textarea)
    await user.type(textarea, 'New text')
    await user.click(screen.getByRole('button', { name: 'Save' }))
    await waitFor(() => expect(bodies).toEqual([{ final_spec: 'New text' }]))
    await waitFor(() =>
      expect(toast.success).toHaveBeenCalledWith('Spec saved. Check gaps again before you start coding.'),
    )
  })

  // The spec is back before the list is, and that alone closes the editor.
  it('shows the toast, and lets the user edit again, once everything is up to date', async () => {
    let stored = createMockSpec({ status: 'ready', final_spec: 'Old' })
    let lists = 0
    let endList = () => {}
    const list = new Promise<void>((resolve) => (endList = resolve))
    server.use(
      http.get('*/api/specs/spec-1', () => HttpResponse.json(stored)),
      http.get('*/api/specs', async () => {
        if (++lists > 1) await list
        return HttpResponse.json([stored])
      }),
      http.patch('*/api/specs/spec-1', async ({ request }) => {
        stored = { ...stored, ...((await request.json()) as Partial<Spec>) }
        return HttpResponse.json(stored)
      }),
    )
    function Workspace() {
      useSpecs()
      const { data } = useSpec('spec-1')
      return data ? <EditableSpec spec={data} /> : null
    }
    const user = userEvent.setup()
    renderWithProviders(<Workspace />)
    await user.click(await screen.findByRole('button', { name: 'Edit' }))
    await user.type(screen.getByRole('textbox'), ' edited')
    await user.click(screen.getByRole('button', { name: 'Save' }))

    expect(await screen.findByText('Old edited')).toBeInTheDocument()
    await waitFor(() => expect(screen.queryByRole('textbox')).not.toBeInTheDocument())
    // The save that is still ending would close an editor opened now.
    expect(screen.getByRole('button', { name: 'Edit' })).toBeDisabled()

    endList()
    await waitFor(() =>
      expect(toast.success).toHaveBeenCalledWith('Spec saved. Check gaps again before you start coding.'),
    )
    expect(screen.getByRole('button', { name: 'Edit' })).toBeEnabled()
  })

  it('disables Save when unchanged or blank, and Cancel closes the editor', async () => {
    const user = userEvent.setup()
    renderWithProviders(<EditableSpec spec={createMockSpec({ status: 'ready', final_spec: 'Old' })} />)
    await user.click(screen.getByRole('button', { name: 'Edit' }))
    expect(screen.getByRole('button', { name: 'Save' })).toBeDisabled()
    await user.clear(screen.getByRole('textbox'))
    expect(screen.getByRole('button', { name: 'Save' })).toBeDisabled()
    await user.click(screen.getByRole('button', { name: 'Cancel' }))
    expect(screen.queryByRole('textbox')).not.toBeInTheDocument()
  })

  it('waits for a run to end before Save, and keeps what the user wrote', async () => {
    const spec = createMockSpec({ status: 'ready', final_spec: 'Old' })
    const user = userEvent.setup()
    const { rerender } = renderWithProviders(<EditableSpec spec={spec} />)
    await user.click(screen.getByRole('button', { name: 'Edit' }))
    await user.type(screen.getByRole('textbox'), ' edited')
    expect(screen.getByRole('button', { name: 'Save' })).toBeEnabled()

    rerender(<EditableSpec spec={{ ...spec, status: 'generating' }} />)
    expect(screen.getByRole('button', { name: 'Save' })).toBeDisabled()
    expect(screen.getByRole('textbox')).toHaveValue('Old edited')
  })

  describe('when the stored text changes during an edit', () => {
    const before = createMockSpec({ status: 'ready', final_spec: 'Old' })
    const after = createMockSpec({ status: 'ready', final_spec: 'New' })
    const notice = () => screen.queryByText(/^The spec changed since you started editing\./)

    it('closes an edit without changes', async () => {
      const user = userEvent.setup()
      const { rerender } = renderWithProviders(<EditableSpec spec={before} />)
      await user.click(screen.getByRole('button', { name: 'Edit' }))

      rerender(<EditableSpec spec={after} />)
      expect(screen.queryByRole('textbox')).not.toBeInTheDocument()
      expect(screen.getByText('New')).toBeInTheDocument()
    })

    it('keeps an edit with changes, where the user is writing, and says that the spec changed', async () => {
      const user = userEvent.setup()
      const { rerender } = renderWithProviders(<EditableSpec spec={before} />)
      await user.click(screen.getByRole('button', { name: 'Edit' }))
      const box = screen.getByRole('textbox')
      await user.type(box, ' edited')
      expect(notice()).not.toBeInTheDocument()

      rerender(<EditableSpec spec={after} />)
      expect(screen.getByRole('textbox')).toBe(box)
      expect(box).toHaveFocus()
      expect(box).toHaveValue('Old edited')
      expect(notice()).toHaveTextContent(
        'The spec changed since you started editing. Saving your edit replaces the new version.',
      )
      expect(notice()).toHaveAttribute('role', 'status')

      await user.click(screen.getByRole('button', { name: 'Cancel' }))
      expect(screen.getByText('New')).toBeInTheDocument()
    })

    it('does not close the editor when the user types the first text back', async () => {
      const user = userEvent.setup()
      const { rerender } = renderWithProviders(<EditableSpec spec={before} />)
      await user.click(screen.getByRole('button', { name: 'Edit' }))
      await user.type(screen.getByRole('textbox'), '!')
      rerender(<EditableSpec spec={after} />)
      await user.type(screen.getByRole('textbox'), '{Backspace}')
      expect(screen.getByRole('textbox')).toHaveValue('Old')
      expect(notice()).toBeInTheDocument()
    })
  })
})
