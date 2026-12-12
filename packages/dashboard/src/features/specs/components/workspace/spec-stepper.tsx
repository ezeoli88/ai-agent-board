'use client'

import { Check, AlertTriangle, Loader2 } from 'lucide-react'
import { cn } from '@/lib/utils'
import { getSteps, type StepState } from '../../lib/stage'
import type { Spec } from '../../types'

const STATE_TEXT: Record<StepState, string> = {
  done: 'done',
  current: 'current',
  running: 'running',
  warning: 'needs attention',
  pending: 'pending',
}

interface SpecStepperProps {
  spec: Spec
}

/** Stepper Clarify idea → Write spec → Check gaps → Start coding. */
export function SpecStepper({ spec }: SpecStepperProps) {
  const steps = getSteps(spec)

  return (
    <ol className="flex flex-wrap items-center gap-x-2 gap-y-1 text-sm" aria-label="Spec progress">
      {steps.map((step, i) => {
        const isCurrent = step.state === 'current' || step.state === 'running' || step.state === 'warning'
        return (
          <li
            key={step.key}
            aria-current={isCurrent ? 'step' : undefined}
            className={cn(
              'flex items-center gap-2 rounded-md px-2 py-1',
              step.state === 'pending' && 'text-muted-foreground',
              step.state === 'done' && 'text-foreground',
              isCurrent && 'bg-muted font-medium text-foreground',
              step.state === 'warning' && 'text-amber-600 dark:text-amber-400',
            )}
          >
            <span
              aria-hidden="true"
              className={cn(
                'flex h-5 w-5 items-center justify-center rounded-full border text-xs',
                step.state === 'done' && 'border-green-500/50 bg-green-500/10 text-green-600',
                step.state === 'warning' && 'border-amber-500/50',
              )}
            >
              {step.state === 'done' ? (
                <Check className="h-3 w-3" />
              ) : step.state === 'running' ? (
                <Loader2 className="h-3 w-3 animate-spin" />
              ) : step.state === 'warning' ? (
                <AlertTriangle className="h-3 w-3" />
              ) : (
                i + 1
              )}
            </span>
            <span>{step.label}</span>
            <span className="sr-only">{STATE_TEXT[step.state]}</span>
          </li>
        )
      })}
    </ol>
  )
}
