'use client'

import { ShieldAlert } from 'lucide-react'
import { cn } from '@/lib/utils'
import type { BriefState } from '../../types'

interface SecurityWarningsProps {
  state: BriefState | null
  className?: string
}

/** Secrets the agent found in the user's text or files. Nothing when there are none. */
export function SecurityWarnings({ state, className }: SecurityWarningsProps) {
  const findings = state?.security_findings ?? []
  if (findings.length === 0) return null

  return (
    <div className={cn('space-y-1 rounded-md border border-amber-500/40 bg-amber-500/10 p-2', className)}>
      <h4 className="flex items-center gap-1.5 text-sm font-medium text-amber-700 dark:text-amber-400">
        <ShieldAlert className="h-4 w-4" aria-hidden="true" />
        Security warnings
      </h4>
      <ul className="space-y-1 text-xs">
        {findings.map((f, i) => (
          <li key={`${f.file}-${i}`}>
            <span className="font-mono">{f.file}</span> · {f.kind}
            <p className="break-all font-mono text-muted-foreground">{f.excerpt}</p>
          </li>
        ))}
      </ul>
    </div>
  )
}
