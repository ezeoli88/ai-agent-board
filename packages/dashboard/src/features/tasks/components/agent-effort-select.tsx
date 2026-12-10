'use client'

import { AlertTriangle } from 'lucide-react'
import type { AgentEffort, AgentModel } from '@dash-agent/shared'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select'
import { cn } from '@/lib/utils'
import {
  AGENT_EFFORT_LABELS,
  DEFAULT_EFFORT_VALUE,
  getDefaultEffortLabel,
  getEffortLabel,
  getModelEffortLevels,
  isAgentEffort,
} from '../utils/agent-effort'

export interface AgentEffortSelectProps {
  /** Model whose `effort_levels` populate the options. */
  model: AgentModel | null | undefined
  /** Selected effort; `null` renders the "Default" option. */
  value: AgentEffort | null
  onValueChange: (effort: AgentEffort | null) => void
  id?: string
  disabled?: boolean
  /** Extra classes for the trigger (sizing differs between dialog and compact views). */
  triggerClassName?: string
  /** Required when there is no visible <label> pointing at `id`. */
  'aria-label'?: string
}

/**
 * Reasoning effort select. Options are "Default" (null) followed by the model's
 * supported levels. A stored value that the model no longer lists is kept as an
 * extra option so the trigger never renders blank.
 *
 * Callers decide visibility (see `getModelEffortLevels`) so they can render
 * the surrounding label conditionally.
 */
export function AgentEffortSelect({
  model,
  value,
  onValueChange,
  id,
  disabled,
  triggerClassName,
  'aria-label': ariaLabel,
}: AgentEffortSelectProps) {
  const levels = getModelEffortLevels(model)
  const isStaleValue = value !== null && !levels.includes(value)

  const handleValueChange = (next: string) => {
    if (next === DEFAULT_EFFORT_VALUE) {
      onValueChange(null)
    } else if (isAgentEffort(next)) {
      onValueChange(next)
    }
    // Anything else (notably '' from Radix's hidden native <select> inside a
    // form, see useAgentSelection) is not a user choice and is ignored.
  }

  return (
    <Select
      value={value ?? DEFAULT_EFFORT_VALUE}
      onValueChange={handleValueChange}
      disabled={disabled}
    >
      <SelectTrigger id={id} aria-label={ariaLabel} className={cn('w-full', triggerClassName)}>
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        <SelectItem value={DEFAULT_EFFORT_VALUE}>{getDefaultEffortLabel(model)}</SelectItem>
        {levels.map((level) => (
          <SelectItem key={level} value={level}>
            {AGENT_EFFORT_LABELS[level]}
          </SelectItem>
        ))}
        {isStaleValue && <SelectItem value={value}>{getEffortLabel(value)}</SelectItem>}
      </SelectContent>
    </Select>
  )
}

interface AgentNoticeProps {
  notice: string | null | undefined
  /** Id for the notice text, so the agent select can reference it via aria-describedby. */
  id?: string
  className?: string
}

/**
 * Provider warning shown under the agent selectors (e.g. unsupported account
 * types). The wrapper is a polite live region so switching to an agent with a
 * notice is announced to screen readers.
 */
export function AgentNotice({ notice, id, className }: AgentNoticeProps) {
  return (
    <div aria-live="polite" className={className}>
      {notice ? (
        <p id={id} className="flex items-start gap-1.5 text-xs text-amber-700 dark:text-amber-400">
          <AlertTriangle className="mt-px size-3.5 shrink-0" aria-hidden="true" />
          <span>{notice}</span>
        </p>
      ) : null}
    </div>
  )
}
