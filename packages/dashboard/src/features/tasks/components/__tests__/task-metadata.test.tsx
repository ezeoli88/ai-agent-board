import { describe, expect, it } from 'vitest'
import { createMockTask } from '@/test/fixtures'
import { renderWithProviders, screen } from '@/test/test-utils'
import { TaskMetadata } from '../task-metadata'

describe('TaskMetadata', () => {
  it.each([
    ['canceled', 'Canceled', false],
    ['failed', 'Error', true],
    ['merge_conflicts', 'Merge Conflicts', true],
  ] as const)('says why a %s task ended, in red only for a problem', (status, title, isRed) => {
    renderWithProviders(<TaskMetadata task={createMockTask({ status, error: 'Why it ended' })} />)
    const classes = [screen.getByText(title), screen.getByText('Why it ended')].map((element) => element.className)
    for (const each of classes) expect(/destructive/.test(each)).toBe(isRed)
  })
})
