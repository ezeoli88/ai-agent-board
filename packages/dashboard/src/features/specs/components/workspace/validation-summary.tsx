'use client'

import { useState } from 'react'
import { ChevronDown } from 'lucide-react'
import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '@/components/ui/collapsible'
import { cn } from '@/lib/utils'
import { ApiClientError } from '@/lib/api-client'
import { useOverrideValidation, useSendToTasks, useValidateSpec } from '../../hooks/use-spec-actions'
import { canSendToTasks, currentValidation, isOverridden } from '../../lib/stage'
import { DirtyTreeBox } from './dirty-tree-box'
import { UnsavedEditReason } from './unsaved-edit-reason'
import type { Spec, ValidationGap } from '../../types'

interface ValidationSummaryProps {
  spec: Spec
  /** Blocks what would go on with the spec as it was before the user's edit. */
  hasUnsavedEdit?: boolean
}

const capitalize = (s: string) => s.charAt(0).toUpperCase() + s.slice(1)

const formatGap = (gap: ValidationGap) =>
  `${gap.id} · ${capitalize(gap.kind)} · ${capitalize(gap.artifact)} — ${gap.description}`

/** Result of the coverage validation and the actions that follow from it. */
export function ValidationSummary({ spec, hasUnsavedEdit = false }: ValidationSummaryProps) {
  const validate = useValidateSpec()
  const override = useOverrideValidation()
  const send = useSendToTasks()
  const [dirtyFiles, setDirtyFiles] = useState<string[] | null>(null)
  const validation = currentValidation(spec)

  const runValidate = () => validate.mutate(spec.id, { onError: (err) => toast.error(err.message) })
  const runOverride = () => override.mutate(spec.id, { onError: (err) => toast.error(err.message) })

  const runSend = () => {
    setDirtyFiles(null)
    send.mutate(spec.id, {
      onError: (err) => {
        if (err instanceof ApiClientError && err.code === 'DIRTY_TREE') {
          setDirtyFiles(err.details?.files ?? [])
        } else {
          toast.error(err.message)
        }
      },
    })
  }

  if (!validation) {
    const stale = !!spec.validation?.stale
    return (
      <div className="flex items-center justify-between gap-3 rounded-lg border p-4">
        <div className="min-w-0 space-y-1">
          <p className="text-sm text-muted-foreground">
            {stale ? 'The spec changed since the last check.' : 'Not checked for gaps yet.'}
          </p>
          {hasUnsavedEdit && <UnsavedEditReason id="check-blocked-reason" document="spec" />}
        </div>
        <Button
          type="button"
          size="sm"
          disabled={validate.isPending || hasUnsavedEdit}
          aria-describedby={hasUnsavedEdit ? 'check-blocked-reason' : undefined}
          onClick={runValidate}
        >
          {stale ? 'Check gaps again' : 'Check gaps'}
        </Button>
      </div>
    )
  }

  const { gaps } = validation
  const overridden = isOverridden(spec)

  return (
    <div className="space-y-3 rounded-lg border p-4">
      <p className="text-sm font-medium">Coverage {validation.coverage}%</p>

      {gaps.length === 0 ? (
        <p className="text-sm text-muted-foreground">No gaps found.</p>
      ) : (
        <ul aria-label="Gaps" className="space-y-1 text-sm">
          {gaps.map((gap) => (
            <li key={gap.id}>{formatGap(gap)}</li>
          ))}
        </ul>
      )}

      <CoveredList covered={validation.covered} />

      {gaps.length > 0 && !overridden && (
        <div className="flex flex-wrap items-center gap-3">
          <Button type="button" variant="outline" size="sm" disabled={override.isPending} onClick={runOverride}>
            Accept gaps
          </Button>
          <p className="text-sm text-muted-foreground">Or ask for changes in the chat to close the gaps.</p>
        </div>
      )}
      {gaps.length > 0 && overridden && (
        <p className="text-sm text-muted-foreground">You accepted {gaps.length} gap(s).</p>
      )}

      {canSendToTasks(spec) && (
        <div className="space-y-3">
          <div className="flex flex-wrap items-center gap-3">
            <Button
              type="button"
              size="sm"
              disabled={send.isPending || hasUnsavedEdit}
              aria-describedby={hasUnsavedEdit ? 'start-coding-blocked-reason' : undefined}
              onClick={runSend}
            >
              Start coding
            </Button>
            {hasUnsavedEdit && <UnsavedEditReason id="start-coding-blocked-reason" document="spec" />}
          </div>
          {dirtyFiles && <DirtyTreeBox files={dirtyFiles} />}
        </div>
      )}
    </div>
  )
}

function CoveredList({ covered }: { covered: string[] }) {
  const [open, setOpen] = useState(false)
  return (
    <Collapsible open={open} onOpenChange={setOpen}>
      <CollapsibleTrigger asChild>
        <Button type="button" variant="ghost" size="sm" className="-ml-3 gap-1">
          Covered ({covered.length})
          <ChevronDown
            className={cn('size-4 transition-transform motion-reduce:transition-none', open && 'rotate-180')}
            aria-hidden="true"
          />
        </Button>
      </CollapsibleTrigger>
      <CollapsibleContent>
        <ul className="list-disc space-y-0.5 pl-5 text-sm">
          {/* An agent may repeat an item: the index keeps keys unique. */}
          {covered.map((item, i) => (
            <li key={`${i}-${item}`}>{item}</li>
          ))}
        </ul>
      </CollapsibleContent>
    </Collapsible>
  )
}
