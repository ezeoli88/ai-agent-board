import { beforeEach, describe, expect, it, vi } from 'vitest'
import { http, HttpResponse } from 'msw'
import { toast } from 'sonner'
import { server } from '@/test/msw-server'
import { createMockSpec } from '@/test/fixtures'
import { renderWithProviders, screen, userEvent, waitFor } from '@/test/test-utils'
import { GeneratedSpecView } from '../generated-spec-view'

vi.mock('sonner', () => ({ toast: { error: vi.fn(), success: vi.fn() } }))

describe('GeneratedSpecView', () => {
  beforeEach(() => vi.mocked(toast.success).mockClear())

  it('renders final_spec over draft_spec through Markdown', () => {
    renderWithProviders(
      <GeneratedSpecView
        spec={createMockSpec({ draft_spec: 'draft', final_spec: '## Final **text**' })}
        editable={false}
      />,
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
    renderWithProviders(<GeneratedSpecView spec={createMockSpec({ final_spec: 'Old' })} editable />)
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

  it('disables Save when unchanged or blank, and Cancel closes the editor', async () => {
    const user = userEvent.setup()
    renderWithProviders(<GeneratedSpecView spec={createMockSpec({ final_spec: 'Old' })} editable />)
    await user.click(screen.getByRole('button', { name: 'Edit' }))
    expect(screen.getByRole('button', { name: 'Save' })).toBeDisabled()
    await user.clear(screen.getByRole('textbox'))
    expect(screen.getByRole('button', { name: 'Save' })).toBeDisabled()
    await user.click(screen.getByRole('button', { name: 'Cancel' }))
    expect(screen.queryByRole('textbox')).not.toBeInTheDocument()
  })
})
