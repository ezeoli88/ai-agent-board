import { describe, it, expect } from 'vitest'
import { render, screen } from '@testing-library/react'
import { BriefChecklist } from '../brief-checklist'
import type { BriefState } from '../../../types'

const state: BriefState = {
  categories: {
    problem: 'clear',
    user: 'clear',
    done_criteria: 'ambiguous',
    out_of_scope: 'missing',
    constraints: 'clear',
    ui_flow: 'missing',
  },
  security_findings: [
    { file: 'notes.md', kind: 'api_key', excerpt: 'sk-live-abc…', action: 'redact' },
  ],
}

describe('BriefChecklist', () => {
  it('shows the six rows with their state in the accessible name', () => {
    render(<BriefChecklist state={state} />)
    expect(screen.getAllByRole('listitem').filter((li) => li.dataset.category)).toHaveLength(6)
    expect(screen.getByRole('listitem', { name: /done criteria/i })).toHaveAccessibleName(/ambiguous/)
    expect(screen.getByRole('listitem', { name: /^problem/i })).toHaveAccessibleName(/clear/)
  })

  it('treats a null state as all missing', () => {
    render(<BriefChecklist state={null} />)
    for (const label of ['Problem', 'User', 'Done criteria', 'Out of scope', 'Technical constraints', 'UI / flow']) {
      expect(screen.getByRole('listitem', { name: new RegExp(label.replace('/', '\\/'), 'i') })).toHaveAccessibleName(/missing/)
    }
  })

  it('lists security findings with file, kind and excerpt', () => {
    render(<BriefChecklist state={state} />)
    expect(screen.getByRole('heading', { name: /security warnings/i })).toBeInTheDocument()
    expect(screen.getByText('notes.md')).toBeInTheDocument()
    expect(screen.getByText(/api_key/)).toBeInTheDocument()
    expect(screen.getByText(/sk-live-abc/)).toBeInTheDocument()
  })
})
