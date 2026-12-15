import { describe, expect, it } from 'vitest'
import { toReturnPath } from '../return-path'

describe('toReturnPath', () => {
  it.each(['/specs', '/specs/spec-1', '/diff/8f14e45f-ceea-467f-a0e6-d3b1b6a1c111', '/settings'])(
    'accepts %s, a page that needs a repo',
    (path) => {
      expect(toReturnPath(path)).toBe(path)
    },
  )

  it.each([
    ['another site', 'https://evil.example/specs'],
    ['a protocol-relative URL', '//evil.example/specs'],
    ['a backslash URL', '/\\evil.example'],
    ['a script', 'javascript:alert(1)'],
    ['a path that climbs', '/specs/../repos'],
    ['an external URL after a valid path', '/specs/s1\nhttps://evil.example'],
    ['a page that does not need a repo', '/repos'],
    ['the board, where a choice goes anyway', '/board'],
    ['an unknown page', '/nope'],
    ['nothing', undefined],
    ['a number', 7],
  ])('refuses %s', (_, value) => {
    expect(toReturnPath(value)).toBeUndefined()
  })
})
