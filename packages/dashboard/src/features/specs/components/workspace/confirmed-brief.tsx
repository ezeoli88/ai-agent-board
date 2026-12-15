'use client'

import { useState } from 'react'
import { ChevronDown } from 'lucide-react'
import { toast } from 'sonner'
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  AlertDialogTrigger,
} from '@/components/ui/alert-dialog'
import { Button } from '@/components/ui/button'
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '@/components/ui/collapsible'
import { Markdown } from '@/components/shared/markdown'
import { cn } from '@/lib/utils'
import { useReopenBrief } from '../../hooks/use-spec-actions'
import type { Spec } from '../../types'
import { UnsavedEditReason } from './unsaved-edit-reason'

interface ConfirmedBriefProps {
  spec: Spec
  /** Blocks the way back: an edit of the spec would be lost. */
  hasUnsavedEdit?: boolean
}

/**
 * The confirmed brief, collapsed by default, with a way back to the refine
 * stage. Going back asks first: it clears the adjust chat at once, and the
 * next confirm regenerates the spec and tasks from scratch.
 */
export function ConfirmedBrief({ spec, hasUnsavedEdit = false }: ConfirmedBriefProps) {
  const [open, setOpen] = useState(false)
  const reopen = useReopenBrief()
  const isGenerating = spec.status === 'generating'

  return (
    <Collapsible open={open} onOpenChange={setOpen} className="shrink-0 rounded-lg border">
      <div className="flex items-center justify-between gap-2 pr-3">
        <CollapsibleTrigger asChild>
          <Button type="button" variant="ghost" className="flex-1 justify-between px-4">
            <span className="text-sm font-medium">Confirmed brief</span>
            <ChevronDown
              className={cn('size-4 transition-transform motion-reduce:transition-none', open && 'rotate-180')}
              aria-hidden="true"
            />
          </Button>
        </CollapsibleTrigger>
        <AlertDialog>
          <AlertDialogTrigger asChild>
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={isGenerating || reopen.isPending || hasUnsavedEdit}
              aria-describedby={hasUnsavedEdit ? 'edit-brief-blocked-reason' : undefined}
            >
              Edit brief
            </Button>
          </AlertDialogTrigger>
          <AlertDialogContent>
            <AlertDialogHeader>
              <AlertDialogTitle>Edit the brief?</AlertDialogTitle>
              <AlertDialogDescription>
                The adjust chat is cleared now. Confirming the brief again rewrites the spec and tasks from
                scratch, replacing your edits.
              </AlertDialogDescription>
            </AlertDialogHeader>
            <AlertDialogFooter>
              <AlertDialogCancel>Cancel</AlertDialogCancel>
              <AlertDialogAction
                variant="destructive"
                onClick={() => reopen.mutate(spec.id, { onError: (err) => toast.error(err.message) })}
              >
                Edit brief
              </AlertDialogAction>
            </AlertDialogFooter>
          </AlertDialogContent>
        </AlertDialog>
      </div>
      {hasUnsavedEdit && (
        <UnsavedEditReason id="edit-brief-blocked-reason" document="spec" className="px-3 pb-2 text-right" />
      )}
      <CollapsibleContent className="max-h-96 overflow-y-auto border-t px-4 py-3">
        <Markdown content={spec.brief ?? ''} />
      </CollapsibleContent>
    </Collapsible>
  )
}
