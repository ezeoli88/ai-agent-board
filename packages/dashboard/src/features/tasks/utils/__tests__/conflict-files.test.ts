import { describe, it, expect } from 'vitest'
import { parseConflictFiles } from '../conflict-files'

describe('parseConflictFiles', () => {
  it('reads the JSON array the server stores as text', () => {
    expect(parseConflictFiles('["src/a.ts","docs/año nuevo.md"]')).toEqual(['src/a.ts', 'docs/año nuevo.md'])
  })

  it.each([null, undefined, '', 'not json', '{"a":1}', '"src/a.ts"'])('reads %j as no files', (raw) => {
    expect(parseConflictFiles(raw)).toEqual([])
  })

  it('drops entries that are not text', () => {
    expect(parseConflictFiles('["a.ts",3,null]')).toEqual(['a.ts'])
  })
})
