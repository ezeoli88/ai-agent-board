'use client'

import { cn } from '@/lib/utils'
import { formatRelativeTime, truncateText } from '@/lib/formatters'
import { getListHint, getSteps, type HintTone, type StepState } from '../../lib/stage'
import type { Spec } from '../../types'

const TONE_CLASSES: Record<HintTone, string> = {
  info: 'text-primary',
  warning: 'text-amber-600 dark:text-amber-400',
  success: 'text-green-600',
  muted: 'text-muted-foreground',
}

const SEGMENT_CLASSES: Record<StepState, string> = {
  done: 'bg-green-500',
  current: 'bg-primary',
  running: 'bg-primary animate-pulse motion-reduce:animate-none',
  warning: 'bg-amber-500',
  pending: 'bg-muted',
}

interface SpecListRowProps {
  spec: Spec
  selected: boolean
  onSelect: (id: string) => void
}

export function SpecListRow({ spec, selected, onSelect }: SpecListRowProps) {
  const hint = getListHint(spec)
  // The bar covers only refine/generate/validate; "send" is not a stretch of work
  const segments = getSteps(spec).slice(0, 3)
  const title = spec.title?.trim() || truncateText(spec.user_input, 80) || 'Untitled Spec'

  return (
    <button
      type="button"
      onClick={() => onSelect(spec.id)}
      aria-current={selected ? 'true' : undefined}
      className={cn(
        'flex w-full flex-col gap-1.5 rounded-lg border border-transparent px-3 py-2.5 text-left',
        'transition-colors hover:bg-muted/60',
        'focus:outline-none focus-visible:ring-2 focus-visible:ring-ring',
        selected && 'border-border bg-muted',
      )}
    >
      <span className="line-clamp-2 wrap-anywhere text-sm font-medium leading-tight text-foreground">{title}</span>
      <span className="flex items-center justify-between gap-2 text-xs">
        <span className={TONE_CLASSES[hint.tone]}>{hint.text}</span>
        <span className="shrink-0 text-muted-foreground">{formatRelativeTime(spec.updated_at)}</span>
      </span>
      <span className="flex gap-1" aria-hidden="true">
        {segments.map((s) => (
          <span key={s.key} className={cn('h-1 flex-1 rounded-full', SEGMENT_CLASSES[s.state])} />
        ))}
      </span>
    </button>
  )
}
