import { describe, it, expect } from 'vitest'
import { http, HttpResponse } from 'msw'
import { SpecSchema, TaskSchema } from '@dash-agent/shared'
import { server } from '@/test/msw-server'
import { ApiClientError, specsApi } from '../api-client'
import { createMockChainTask, createMockSpec, createMockTask } from '@/test/fixtures'

describe('chain schemas', () => {
  it('applies defaults to an old task payload without the new fields', () => {
    const { kind, spec_order, touches, commit_sha, extra_files, verification, run_note, base_commit, ...old } =
      createMockTask({ status: 'draft' }) as Record<string, unknown>
    void [kind, spec_order, touches, commit_sha, extra_files, verification, run_note, base_commit]
    const parsed = TaskSchema.parse({
      ...old,
      id: '11111111-1111-4111-8111-111111111111',
      repository_id: null,
      repo_url: 'https://example.com/r.git',
      description: 'd',
      build_command: null,
      generated_spec: null,
      generated_spec_at: null,
      final_spec: null,
      spec_approved_at: null,
      pr_url: null,
      error: null,
    })
    expect(parsed.kind).toBe('standard')
    expect(parsed.spec_order).toBeNull()
    expect(parsed.touches).toEqual([])
    expect(parsed.extra_files).toEqual([])
    expect(parsed.commit_sha).toBeNull()
    expect(parsed.verification).toBeNull()
    expect(parsed.run_note).toBeNull()
    expect(parsed.base_commit).toBeUndefined()
  })

  it('parses a spec PR card with a verification', () => {
    const card = createMockChainTask({
      kind: 'spec_pr',
      spec_order: null,
      verification: { result: 'done', tests: 'pass', notes: 'ok', dirty_files: ['a.ts'] },
      base_commit: 'abc123',
    })
    const parsed = TaskSchema.parse({
      ...card,
      id: '22222222-2222-4222-8222-222222222222',
      repository_id: null,
      repo_url: 'https://example.com/r.git',
      description: 'd',
      build_command: null,
      generated_spec: null,
      generated_spec_at: null,
      final_spec: null,
      spec_approved_at: null,
      pr_url: null,
      error: null,
    })
    expect(parsed.kind).toBe('spec_pr')
    expect(parsed.verification?.dirty_files).toEqual(['a.ts'])
    expect(parsed.base_commit).toBe('abc123')
  })

  it('defaults the new spec fields to null', () => {
    const { branch_name, base_branch, base_commit, pr_task_id, ...old } = createMockSpec() as Record<string, unknown>
    void [branch_name, base_branch, base_commit, pr_task_id]
    const parsed = SpecSchema.parse(old)
    expect(parsed.branch_name).toBeNull()
    expect(parsed.pr_task_id).toBeNull()
  })
})

describe('409 precondition errors', () => {
  it('exposes code and details.files on ApiClientError', async () => {
    server.use(
      http.post('*/api/specs/s1/send', () =>
        HttpResponse.json(
          {
            error: 'Conflict',
            message: 'dirty',
            code: 'DIRTY_TREE',
            details: [
              { field: 'files', message: 'a.ts' },
              { field: 'files', message: 'b.ts' },
            ],
          },
          { status: 409 },
        ),
      ),
    )
    const err = await specsApi.send('s1').catch((e: unknown) => e)
    expect(err).toBeInstanceOf(ApiClientError)
    expect((err as ApiClientError).code).toBe('DIRTY_TREE')
    expect((err as ApiClientError).details?.files).toEqual(['a.ts', 'b.ts'])
  })
})
