import { describe, expect, it } from 'vitest'
import { http, HttpResponse } from 'msw'
import { server } from '@/test/msw-server'
import { createMockSpec } from '@/test/fixtures'
import { renderWithProviders, screen, waitFor } from '@/test/test-utils'
import type { Spec } from '@/features/specs/types'
import { ChainBanner } from '../chain-banner'

function mockSpecs(specs: Spec[]) {
  server.use(http.get('*/api/specs', () => HttpResponse.json(specs)))
}

describe('ChainBanner', () => {
  it('shows the running notice for a sent, generating spec', async () => {
    mockSpecs([createMockSpec({ stage: 'sent', status: 'generating', branch_name: 'spec/notify-abcd1234' })])
    renderWithProviders(<ChainBanner repositoryId="repo-1" />)
    expect(
      await screen.findByText(
        "Running in your checkout · branch spec/notify-abcd1234 · don't edit this repo until it finishes",
      ),
    ).toBeInTheDocument()
  })

  it('is hidden when no spec is running', async () => {
    mockSpecs([
      createMockSpec({ stage: 'sent', status: 'ready', branch_name: 'spec/x-1' }),
      createMockSpec({ id: 's2', stage: 'refine', status: 'generating' }),
    ])
    renderWithProviders(<ChainBanner repositoryId="repo-1" />)
    await waitFor(() => expect(screen.queryByText(/Running in your checkout/)).not.toBeInTheDocument())
  })

  it('is hidden without a selected repository', () => {
    mockSpecs([createMockSpec({ stage: 'sent', status: 'generating', branch_name: 'spec/x-1' })])
    renderWithProviders(<ChainBanner repositoryId={undefined} />)
    expect(screen.queryByText(/Running in your checkout/)).not.toBeInTheDocument()
  })
})
