import { describe, it, expect, vi, beforeEach } from 'vitest'
import { render } from '@/test/test-utils'
import type { FileChange } from '../../types'
import { DiffViewer } from '../diff-viewer'

// ---------------------------------------------------------------------------
// Mocks
// ---------------------------------------------------------------------------

// react-diff-viewer-continued does not run in jsdom: the mock records what it
// is given to compare.
const compared = vi.hoisted(() => ({ oldValue: undefined as unknown, newValue: undefined as unknown }))

vi.mock('react-diff-viewer-continued', () => ({
  default: (props: { oldValue?: string; newValue?: string }) => {
    compared.oldValue = props.oldValue
    compared.newValue = props.newValue
    return <div data-testid="diff-viewer" />
  },
  DiffMethod: { WORDS: 'WORDS' },
}))

vi.mock('next-themes', () => ({
  useTheme: () => ({ resolvedTheme: 'light' }),
}))

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

function file(change: Partial<FileChange>): FileChange {
  return { path: 'src/calc.js', status: 'modified', additions: 1, deletions: 1, ...change }
}

describe('DiffViewer', () => {
  beforeEach(() => {
    compared.oldValue = undefined
    compared.newValue = undefined
  })

  // Tasks stored before the server fixed it have the old side from git (LF)
  // and the new side from a Windows checkout (CRLF): compared as they are,
  // every line would differ.
  it('compares both sides with LF line endings', () => {
    render(
      <DiffViewer
        file={file({
          oldContent: 'function add(a, b) {\n  return a + b;\n}\n',
          newContent: 'function add(a, b) {\r\n  return b + a;\r\n}\r\n',
        })}
      />
    )

    expect(compared.oldValue).toBe('function add(a, b) {\n  return a + b;\n}\n')
    expect(compared.newValue).toBe('function add(a, b) {\n  return b + a;\n}\n')
  })

  it('normalizes the old side too, and keeps a lone CR', () => {
    render(
      <DiffViewer
        file={file({
          oldContent: 'one\r\ntwo\r\n',
          newContent: 'one\rtwo\n',
        })}
      />
    )

    expect(compared.oldValue).toBe('one\ntwo\n')
    expect(compared.newValue).toBe('one\rtwo\n')
  })

  it('compares an added file with an empty old side', () => {
    render(<DiffViewer file={file({ status: 'added', newContent: 'fresh\r\n' })} />)

    expect(compared.oldValue).toBe('')
    expect(compared.newValue).toBe('fresh\n')
  })
})
