'use client'

import { Check, AlertTriangle, Circle, ShieldAlert } from 'lucide-react'
import { cn } from '@/lib/utils'
import { BRIEF_CATEGORIES, type CategoryState } from '../../types'
import type { BriefState } from '../../types'

const LABELS: Record<(typeof BRIEF_CATEGORIES)[number], string> = {
  problem: 'Problem',
  user: 'User',
  done_criteria: 'Done criteria',
  out_of_scope: 'Out of scope',
  constraints: 'Technical constraints',
  ui_flow: 'UI / flow',
}

function StateIcon({ state }: { state: CategoryState }) {
  if (state === 'clear') return <Check className="h-4 w-4 text-green-600" aria-hidden="true" />
  if (state === 'ambiguous') return <AlertTriangle className="h-4 w-4 text-amber-600" aria-hidden="true" />
  return <Circle className="h-4 w-4 text-muted-foreground" aria-hidden="true" />
}

interface BriefChecklistProps {
  state: BriefState | null
}

/** What the agent still needs to know: one row per brief category. */
export function BriefChecklist({ state }: BriefChecklistProps) {
  const findings = state?.security_findings ?? []

  return (
    <section aria-labelledby="brief-checklist-heading" className="space-y-2">
      <h3 id="brief-checklist-heading" className="text-sm font-medium">
        Brief checklist
      </h3>
      <ul className="space-y-1">
        {BRIEF_CATEGORIES.map((key) => {
          const value: CategoryState = state?.categories[key] ?? 'missing'
          return (
            <li
              key={key}
              data-category={key}
              aria-label={`${LABELS[key]}: ${value}`}
              className={cn(
                'flex items-center gap-2 text-sm',
                value === 'missing' && 'text-muted-foreground',
              )}
            >
              <StateIcon state={value} />
              <span>{LABELS[key]}</span>
            </li>
          )
        })}
      </ul>

      {findings.length > 0 && (
        <div className="space-y-1 rounded-md border border-amber-500/40 bg-amber-500/10 p-2">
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
      )}
    </section>
  )
}
