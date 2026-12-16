import { describe, it, expect } from 'vitest'
import type { SpecPrVerification } from '@dash-agent/shared'
import { TASK_STATUSES, type Task } from '../../types'
import { createMockChainTask } from '@/test/fixtures'
import { areChecksRunning, canOpenInEditor, isVerificationStale, staleChecksText } from '../spec-chain'

const accepted = (kind: 'standard' | 'spec_task' | 'spec_pr') =>
  TASK_STATUSES.filter((status) => canOpenInEditor({ kind, status }))

describe('canOpenInEditor', () => {
  it.each(['spec_task', 'spec_pr'] as const)('accepts a %s in every status except draft', (kind) => {
    expect(accepted(kind)).toEqual(TASK_STATUSES.filter((status) => status !== 'draft'))
  })

  it('accepts a standard task once it started: it keeps its worktree until it is deleted', () => {
    const beforeStart = ['draft', 'backlog', 'refining', 'pending_approval']
    expect(accepted('standard')).toEqual(TASK_STATUSES.filter((status) => !beforeStart.includes(status)))
  })

  it('refuses a spec PR while the server works on its merge', () => {
    const approved = { kind: 'spec_pr', status: 'approved' } as const
    expect(canOpenInEditor({ ...approved, conflict_files: '[]' })).toBe(false)
    expect(canOpenInEditor({ ...approved, conflict_files: null })).toBe(true)
  })
})

const checks = (commit_sha?: string | null): SpecPrVerification => ({
  result: 'done',
  tests: 'pass',
  notes: '',
  dirty_files: [],
  commit_sha,
})
const prCard = (overrides: Partial<Task>) =>
  createMockChainTask({ kind: 'spec_pr', status: 'awaiting_review', ...overrides })

describe('isVerificationStale', () => {
  it.each<[string, string | null, SpecPrVerification | null, boolean]>([
    ['the card has no commit of its own', null, checks('aaa'), false],
    ['neither has a commit', null, checks(), false],
    ['they ran on the last commit', 'aaa', checks('aaa'), false],
    ['they ran on an earlier commit', 'bbb', checks('aaa'), true],
    ['their commit was never recorded', 'bbb', checks(), true],
    ['their commit is null', 'bbb', checks(null), true],
    ['there are no checks', 'bbb', null, false],
  ])('when %s', (_name, commit_sha, verification, stale) => {
    expect(isVerificationStale(prCard({ commit_sha, verification }))).toBe(stale)
  })
})

describe('staleChecksText', () => {
  it('names the commit the checks ran on, when it is known', () => {
    expect(staleChecksText(checks('abcdef1234567'))).toBe('The checks ran on abcdef1, before the last commits.')
    expect(staleChecksText(checks())).toBe('The checks ran before the last commits.')
  })
})

describe('areChecksRunning', () => {
  it.each<[string, Partial<Task>, boolean]>([
    ['a spec PR that runs without a result', { status: 'coding', verification: null }, true],
    ['a spec PR that works on a change request', { status: 'coding', verification: checks() }, false],
    ['a spec PR in review', { status: 'awaiting_review', verification: null }, false],
    ['a running spec task', { kind: 'spec_task', status: 'coding', verification: null }, false],
  ])('%s', (_name, overrides, running) => {
    expect(areChecksRunning(prCard(overrides))).toBe(running)
  })
})
