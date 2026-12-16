import {
  FileText,
  Pencil,
  Terminal,
  FilePlus,
  Search,
  Loader2,
  Check,
  X,
} from 'lucide-react'
import { Badge } from '@/components/ui/badge'
import type { ToolActivityEvent } from '@dash-agent/shared'

function getToolIcon(name: string) {
  const lower = name.toLowerCase()
  if (lower === 'read') return FileText
  if (lower === 'edit') return Pencil
  if (lower === 'bash') return Terminal
  if (lower === 'write') return FilePlus
  if (lower === 'grep' || lower === 'glob') return Search
  return Terminal
}

/**
 * Tools whose summary is a path, in lower case. The names differ between agents.
 * Any other summary shows whole: in a command, a search pattern or a URL, what
 * follows the last slash says something else (`git status 2>/dev/null`).
 */
const PATH_TOOLS = new Set([
  // Claude Code, and Copilot with `create` and `delete`
  'read', 'edit', 'multiedit', 'write', 'ls', 'create', 'delete',
  // Antigravity. Its `grep_search` reports the folder it searches.
  'view_file', 'write_to_file', 'replace_file_content', 'multi_replace_file_content', 'list_dir', 'grep_search',
  // The server's own API runner
  'read_file', 'write_file', 'edit_file', 'list_directory',
])

/** The summary without the folders that only take up space. */
function shortenSummary({ name, summary, status }: ToolActivityEvent): string {
  // The summary of a failed call can be its error message.
  if (PATH_TOOLS.has(name.toLowerCase()) && status !== 'error') {
    return summary
      .replace(/^.*[/\\]worktrees[/\\][^/\\]+[/\\]/, '') // strip worktree prefix
      .replace(/^.*[/\\](?=[^/\\]+$)/, '') // for single file, keep just filename
  }
  // On Windows, Codex runs each command with the full path of PowerShell, in quotes.
  return summary.replace(/^"[a-z]:\\[^"]*\\([^"\\]+\.exe)"/i, '$1')
}

export function ToolBadge({ activity }: { activity: ToolActivityEvent }) {
  const Icon = getToolIcon(activity.name)
  const displayName = activity.name || 'Tool'

  const shortSummary = shortenSummary(activity)

  return (
    <div className="flex items-center py-0.5">
      <Badge
        variant="secondary"
        className="gap-1.5 px-2 py-0.5 text-xs font-normal bg-zinc-800 dark:bg-zinc-200 text-zinc-300 dark:text-zinc-600 border-0 max-w-full"
      >
        {activity.status === 'running' ? (
          <Loader2 className="size-3 animate-spin text-blue-400 dark:text-blue-600 shrink-0" />
        ) : activity.status === 'completed' ? (
          <Check className="size-3 text-emerald-400 dark:text-emerald-600 shrink-0" />
        ) : activity.status === 'error' ? (
          <X className="size-3 text-red-400 dark:text-red-600 shrink-0" />
        ) : (
          <Icon className="size-3 shrink-0" />
        )}
        <span className="font-medium text-zinc-200 dark:text-zinc-700">{displayName}</span>
        {shortSummary && (
          <span title={activity.summary} className="truncate max-w-[300px] text-zinc-400 dark:text-zinc-500">
            {shortSummary}
          </span>
        )}
      </Badge>
    </div>
  )
}
