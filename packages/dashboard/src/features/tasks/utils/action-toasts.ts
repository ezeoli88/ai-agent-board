import { toast } from 'sonner'
import { ApiClientError } from '@/lib/api-client'

const MAX_FILES = 5

/** These toasts carry reasons, instructions or file names: they stay longer than sonner's default 4 seconds. */
export const READING_TIME_MS = 10_000

/** The first files, one per line, then "and {n} more". */
function fileLines(files: string[]): string | undefined {
  if (files.length === 0) return undefined
  const hidden = files.length - MAX_FILES
  return [...files.slice(0, MAX_FILES), ...(hidden > 0 ? [`and ${hidden} more`] : [])].join('\n')
}

/**
 * Toast for a failed task action. A 409 is a refusal: the server's message already says what
 * to do, so it shows alone, with the files it names. Any other error shows `message`.
 */
export function toastActionError(error: Error, message: string) {
  if (error instanceof ApiClientError && error.statusCode === 409) {
    toast.error(error.message, {
      description: fileLines(error.details?.files ?? []),
      descriptionClassName: 'whitespace-pre-line break-all',
      duration: READING_TIME_MS,
    })
    return
  }
  toast.error(message, { duration: READING_TIME_MS })
}

/** Toast for a PR created from a spec's card. */
export function toastPrCreated(prUrl?: string) {
  toast.success('Pull request created', { description: prUrl })
}

/**
 * One toast per warning of an action that worked. Show the action's own result first: the last
 * toast is the one in front, and the card already shows the result.
 */
export function toastWarnings(warnings: string[] = []) {
  for (const warning of warnings) toast.warning(warning, { duration: READING_TIME_MS })
}

/** Toast for a PR that was not created because the base branch conflicts (a 200, not an error). */
export function toastMergeConflicts(message?: string) {
  toast.warning(message || 'The base branch has conflicts. Resolve them to create the PR.', {
    duration: READING_TIME_MS,
  })
}

/** Toast for a merge that started when VS Code could not be opened on it. */
export function toastEditorNotOpened(path: string) {
  toast.warning('The merge started, but VS Code could not be opened', {
    description: `Open this folder yourself: ${path}`,
    duration: READING_TIME_MS,
  })
}
