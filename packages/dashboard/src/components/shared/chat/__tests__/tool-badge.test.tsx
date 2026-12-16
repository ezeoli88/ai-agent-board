import { describe, expect, it } from 'vitest'
import { render, screen } from '@testing-library/react'
import type { ToolActivityEvent } from '@dash-agent/shared'
import { ToolBadge } from '../tool-badge'

function renderBadge(name: string, summary: string, status: ToolActivityEvent['status'] = 'completed') {
  render(<ToolBadge activity={{ id: 't1', name, summary, status, timestamp: '2026-12-13T09:00:00Z' }} />)
}

describe('ToolBadge', () => {
  it.each([
    // Claude Code and Codex, Antigravity, the API runner
    ['Bash', 'git status 2>/dev/null'],
    ['run_command', 'cat C:\\work\\worktrees\\task-1\\src\\a.ts'],
    ['bash', '$ ls src/lib'],
    // Not commands, but not file paths either
    ['Grep', 'from "@/lib/utils"'],
    ['Glob', 'src/**/*.test.ts'],
    ['read_url_content', 'https://example.com/docs/api'],
  ])('shows the whole summary of %s', (name, summary) => {
    renderBadge(name, summary)
    expect(screen.getByTitle(summary)).toHaveTextContent(summary)
  })

  it.each([
    ['Read', 'C:\\work\\worktrees\\task-1\\src\\lib\\utils.ts', 'utils.ts'],
    ['Edit', 'C:\\My work\\repo\\src\\a.ts', 'a.ts'],
    ['Write', '/home/me/repo/README.md', 'README.md'],
    ['view_file', 'C:\\work\\repo\\src\\main.rs', 'main.rs'],
    ['read_file', 'read_file: src/lib/utils.ts', 'utils.ts'],
  ])('shows only the file name of the path of %s', (name, summary, fileName) => {
    renderBadge(name, summary)
    // The whole path is in the tooltip.
    expect(screen.getByTitle(summary).textContent).toBe(fileName)
  })

  it('shows the whole error of a file tool', () => {
    const error = 'EISDIR: illegal operation on a directory, read /repo/src'
    renderBadge('Read', error, 'error')
    expect(screen.getByTitle(error)).toHaveTextContent(error)
  })

  it('leaves out the folder of the shell Codex runs a command with on Windows', () => {
    const summary = '"C:\\WINDOWS\\System32\\WindowsPowerShell\\v1.0\\powershell.exe" -Command \'rg --files src/lib\''
    renderBadge('Bash', summary)
    expect(screen.getByTitle(summary).textContent).toBe("powershell.exe -Command 'rg --files src/lib'")
  })
})
