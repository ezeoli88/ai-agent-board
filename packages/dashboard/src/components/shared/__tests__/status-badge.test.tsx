import { describe, it, expect } from 'vitest'
import { render, screen } from '@testing-library/react'
import { StatusBadge } from '../status-badge'
import { BOARD_COLUMNS, STATUS_TO_COLUMN } from '@/features/board/types'

describe('StatusBadge', () => {
  it.each([
    ['planning', 'In Progress'],
    ['in_progress', 'In Progress'],
    ['awaiting_review', 'In Review'],
  ] as const)('labels legacy status %s as %s', (status, label) => {
    render(<StatusBadge status={status} />)
    expect(screen.getByText(label)).toBeInTheDocument()
  })

  it('labels planning and awaiting_review like the board column they appear in', () => {
    const title = (status: 'planning' | 'awaiting_review') =>
      BOARD_COLUMNS.find((c) => c.id === STATUS_TO_COLUMN[status])?.title
    expect(title('planning')).toBe('In Progress')
    expect(title('awaiting_review')).toBe('In Review')
  })
})
