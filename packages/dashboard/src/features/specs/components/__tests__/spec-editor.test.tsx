import { describe, it, expect } from 'vitest'
import { renderWithProviders, screen } from '@/test/test-utils'
import { SpecEditor } from '../spec-editor'

describe('SpecEditor', () => {
  it('renders the spec as formatted markdown in preview', () => {
    renderWithProviders(
      <SpecEditor
        specId="spec-1"
        content={'# Title\n\n| a | b |\n|---|---|\n| 1 | 2 |'}
        readOnly
      />
    )

    expect(screen.getByRole('heading', { name: 'Title' })).toBeInTheDocument()
    expect(screen.getByRole('table')).toBeInTheDocument()
  })
})
