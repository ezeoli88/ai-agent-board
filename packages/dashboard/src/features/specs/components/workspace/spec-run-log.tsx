'use client'

import { useLayoutEffect, useRef } from 'react'
import { cn } from '@/lib/utils'
import type { SpecLogEntry } from '../../hooks/use-spec-sse'
import { dropBlockLines, stripAgentBlocks, stripCutAgentBlocks } from '../../lib/strip-agent-blocks'

interface SpecRunLogProps {
  /** Stream entries, oldest first (the newest is last). */
  logs: SpecLogEntry[]
}

// A simple level-colored list instead of the task `LogEntry`: SpecLogEntry has
// `level: string` and `data: unknown`, which do not map onto the task
// LogEntry's `LogLevel` union and `Record` data without casts hiding mismatches.
function levelClass(level: string): string {
  switch (level) {
    case 'error':
      return 'text-destructive'
    case 'warn':
      return 'text-amber-600 dark:text-amber-400'
    case 'agent':
      return 'text-foreground'
    default:
      return 'text-muted-foreground'
  }
}

/** Prefixes of the `info` logs in which the server repeats the agent's text. */
const AGENT_COPY_PREFIXES = ['Agent: ', 'Result: ']

/**
 * The entry's text without the agent's machine-readable blocks, or `null` when
 * nothing else is left. Only text the agent wrote is cleaned: a tool line or
 * an error may quote a block, and there it is the information.
 */
function visibleText({ level, message }: SpecLogEntry): string | null {
  if (level === 'agent') return stripAgentBlocks(message) || null
  if (level !== 'info') return message
  const prefix = AGENT_COPY_PREFIXES.find((p) => message.startsWith(p))
  if (!prefix) return message
  const text = stripCutAgentBlocks(message.slice(prefix.length))
  return text ? prefix + text : null
}

/** Distance from the bottom (px) that still counts as "at the bottom". */
const BOTTOM_SLACK_PX = 16

/**
 * Live output of an agent run: a scrollable, max-height list that
 * follows new entries while the user is at the bottom. Scrolling up stops
 * that; scrolling back to the bottom resumes it.
 *
 * It scrolls the list itself rather than calling `scrollIntoView` on the last
 * entry (as the conversations do): the list is a small box inside the page,
 * and `scrollIntoView` would also scroll the page to it on every entry.
 */
export function SpecRunLog({ logs }: SpecRunLogProps) {
  const listRef = useRef<HTMLOListElement>(null)
  const followRef = useRef(true)

  // Before paint, so a new entry never shows for a frame at the old scroll.
  useLayoutEffect(() => {
    const list = listRef.current
    if (list && followRef.current) list.scrollTop = list.scrollHeight
  }, [logs])

  function handleScroll() {
    const list = listRef.current
    if (!list) return
    followRef.current = list.scrollHeight - list.scrollTop - list.clientHeight <= BOTTOM_SLACK_PX
  }

  const entries = dropBlockLines(logs).flatMap((entry) => {
    const text = visibleText(entry)
    return text === null ? [] : [{ id: entry.id, level: entry.level, text }]
  })

  if (entries.length === 0) {
    return (
      <p className="rounded-lg border p-3 text-sm text-muted-foreground">
        Waiting for the agent&apos;s first output…
      </p>
    )
  }
  return (
    <ol
      ref={listRef}
      onScroll={handleScroll}
      aria-label="Agent output"
      className="max-h-64 space-y-1 overflow-y-auto rounded-lg border bg-muted/30 p-3 font-mono text-xs"
    >
      {entries.map((entry) => (
        <li key={entry.id} className={cn('break-words whitespace-pre-wrap', levelClass(entry.level))}>
          {entry.text}
        </li>
      ))}
    </ol>
  )
}
