import { describe, expect, it } from 'vitest'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import { createMockSpec } from '@/test/fixtures'
import { renderWithProviders, screen, userEvent, waitFor, within } from '@/test/test-utils'
import { ConfirmedBrief } from '../confirmed-brief'

/** Counts POST /reopen-brief calls. */
function countReopens(): { readonly calls: number } {
  const counter = { calls: 0 }
  server.use(
    http.post('*/api/specs/spec-1/reopen-brief', () => {
      counter.calls++
      return HttpResponse.json(createMockSpec())
    }),
  )
  return counter
}

/** Clicks Edit brief and returns the confirmation dialog it opens. */
async function openEditDialog(user: ReturnType<typeof userEvent.setup>) {
  await user.click(screen.getByRole('button', { name: 'Edit brief' }))
  return screen.findByRole('alertdialog')
}

describe('ConfirmedBrief', () => {
  it('expands to show the brief', async () => {
    const user = userEvent.setup()
    renderWithProviders(<ConfirmedBrief spec={createMockSpec({ brief: 'The **brief**' })} />)
    await user.click(screen.getByRole('button', { name: /Confirmed brief/ }))
    expect(screen.getByText('brief').tagName).toBe('STRONG')
  })

  it('Edit brief asks first and does not reopen yet', async () => {
    const reopens = countReopens()
    const user = userEvent.setup()
    renderWithProviders(<ConfirmedBrief spec={createMockSpec({ brief: 'b', status: 'ready' })} />)

    const dialog = await openEditDialog(user)

    expect(within(dialog).getByText('Edit the brief?')).toBeInTheDocument()
    expect(
      within(dialog).getByText(
        'The adjust chat is cleared now. Confirming the brief again regenerates the spec and tasks from scratch, replacing your edits.',
      ),
    ).toBeInTheDocument()
    expect(within(dialog).getByRole('button', { name: 'Cancel' })).toBeInTheDocument()
    expect(reopens.calls).toBe(0)
  })

  it('confirming the dialog posts /reopen-brief', async () => {
    const reopens = countReopens()
    const user = userEvent.setup()
    renderWithProviders(<ConfirmedBrief spec={createMockSpec({ brief: 'b', status: 'ready' })} />)

    const dialog = await openEditDialog(user)
    await user.click(within(dialog).getByRole('button', { name: 'Edit brief' }))

    await waitFor(() => expect(reopens.calls).toBe(1))
  })

  it('Cancel closes the dialog without reopening', async () => {
    const reopens = countReopens()
    const user = userEvent.setup()
    renderWithProviders(<ConfirmedBrief spec={createMockSpec({ brief: 'b', status: 'ready' })} />)

    const dialog = await openEditDialog(user)
    await user.click(within(dialog).getByRole('button', { name: 'Cancel' }))

    await waitFor(() => expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument())
    expect(reopens.calls).toBe(0)
  })

  it('disables Edit brief while generating', () => {
    renderWithProviders(<ConfirmedBrief spec={createMockSpec({ brief: 'b', status: 'generating' })} />)
    expect(screen.getByRole('button', { name: 'Edit brief' })).toBeDisabled()
  })
})
