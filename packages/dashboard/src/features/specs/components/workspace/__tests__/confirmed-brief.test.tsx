import { describe, expect, it } from 'vitest'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import { createMockSpec } from '@/test/fixtures'
import { renderWithProviders, screen, userEvent, waitFor } from '@/test/test-utils'
import { ConfirmedBrief } from '../confirmed-brief'

describe('ConfirmedBrief', () => {
  it('expands to show the brief', async () => {
    const user = userEvent.setup()
    renderWithProviders(<ConfirmedBrief spec={createMockSpec({ brief: 'The **brief**' })} />)
    await user.click(screen.getByRole('button', { name: /Confirmed brief/ }))
    expect(screen.getByText('brief').tagName).toBe('STRONG')
  })

  it('Edit brief posts /reopen-brief', async () => {
    let called = 0
    server.use(
      http.post('*/api/specs/spec-1/reopen-brief', () => {
        called++
        return HttpResponse.json(createMockSpec())
      }),
    )
    const user = userEvent.setup()
    renderWithProviders(<ConfirmedBrief spec={createMockSpec({ brief: 'b', status: 'ready' })} />)
    await user.click(screen.getByRole('button', { name: 'Edit brief' }))
    await waitFor(() => expect(called).toBe(1))
  })

  it('disables Edit brief while generating', () => {
    renderWithProviders(<ConfirmedBrief spec={createMockSpec({ brief: 'b', status: 'generating' })} />)
    expect(screen.getByRole('button', { name: 'Edit brief' })).toBeDisabled()
  })
})
