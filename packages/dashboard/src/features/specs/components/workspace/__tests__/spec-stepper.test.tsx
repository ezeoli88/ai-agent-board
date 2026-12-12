import { describe, it, expect } from 'vitest'
import { screen, within } from '@testing-library/react'
import { renderWithProviders } from '@/test/test-utils'
import { createMockSpec } from '@/test/fixtures'
import { SpecStepper } from '../spec-stepper'

describe('SpecStepper', () => {
  it('marks the running refine step as current and later steps as pending', () => {
    renderWithProviders(<SpecStepper spec={createMockSpec({ stage: 'refine', status: 'generating' })} />)
    const items = within(screen.getByRole('list')).getAllByRole('listitem')
    expect(items).toHaveLength(4)
    expect(screen.getByText('Clarify idea').closest('li')).toHaveAttribute('aria-current', 'step')
    expect(screen.getByText('Write spec').closest('li')).not.toHaveAttribute('aria-current')
    expect(screen.getByText('Write spec').closest('li')).toHaveTextContent(/pending/i)
  })

  it('marks earlier steps as done', () => {
    renderWithProviders(<SpecStepper spec={createMockSpec({ stage: 'validate', status: 'ready' })} />)
    expect(screen.getByText('Clarify idea').closest('li')).toHaveTextContent(/done/i)
    expect(screen.getByText('Check gaps').closest('li')).toHaveAttribute('aria-current', 'step')
  })

  it('colors a failed step with a defined amber class', () => {
    renderWithProviders(<SpecStepper spec={createMockSpec({ stage: 'refine', status: 'failed' })} />)
    expect(screen.getByText('Clarify idea').closest('li')).toHaveClass('text-amber-600')
  })
})
