import type { Repository } from '@/features/repos/types'

/** A registered repository with sensible defaults; override any field. */
export function createMockRepo(overrides: Partial<Repository> = {}): Repository {
  return {
    id: 'repo-1',
    name: 'test-repo',
    url: 'file:///home/user/test-repo',
    default_branch: 'main',
    detected_stack: { framework: null, state_management: null, styling: null, testing: null },
    conventions: '',
    learned_patterns: [],
    active_tasks_count: 0,
    created_at: '2026-12-11T09:00:00Z',
    updated_at: '2026-12-11T09:00:00Z',
    ...overrides,
  }
}
