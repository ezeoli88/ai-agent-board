'use client'

import { Check, AlertTriangle, Circle } from 'lucide-react'
import { cn } from '@/lib/utils'
import { BRIEF_CATEGORIES, type CategoryState } from '../../types'
import type { BriefState } from '../../types'
import { SecurityWarnings } from './security-warnings'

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

      <SecurityWarnings state={state} />
    </section>
  )
}
