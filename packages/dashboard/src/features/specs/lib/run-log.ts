import type { SpecLogEntry } from '../hooks/use-spec-sse'

/**
 * The newest error the spec's stream reported (a failed run's reason), if
 * any. The reason is not a spec field, but it survives a reload: for a failed
 * spec the stream's replay ends with the latest run's own error, or generic
 * text when that run stored none.
 */
export function lastErrorMessage(logs: SpecLogEntry[]): string | undefined {
  for (let i = logs.length - 1; i >= 0; i--) {
    if (logs[i].level === 'error') return logs[i].message
  }
  return undefined
}
