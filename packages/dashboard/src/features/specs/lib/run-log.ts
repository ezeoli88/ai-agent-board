import type { SpecLogEntry } from '../hooks/use-spec-sse'

/**
 * The newest error the spec's stream reported (a failed run's reason), if
 * any. The server does not store it on the spec, so after a reload only its
 * generic replay message is known.
 */
export function lastErrorMessage(logs: SpecLogEntry[]): string | undefined {
  for (let i = logs.length - 1; i >= 0; i--) {
    if (logs[i].level === 'error') return logs[i].message
  }
  return undefined
}
