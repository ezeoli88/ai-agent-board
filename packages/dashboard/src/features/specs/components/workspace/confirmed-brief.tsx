'use client'

import { useState } from 'react'
import { ChevronDown } from 'lucide-react'
import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '@/components/ui/collapsible'
import { Markdown } from '@/components/shared/markdown'
import { cn } from '@/lib/utils'
import { useReopenBrief } from '../../hooks/use-spec-actions'
import type { Spec } from '../../types'

interface ConfirmedBriefProps {
  spec: Spec
}

/** The confirmed brief, collapsed by default, with a way back to the refine stage. */
export function ConfirmedBrief({ spec }: ConfirmedBriefProps) {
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
        <Button
          type="button"
          variant="outline"
          size="sm"
          disabled={isGenerating || reopen.isPending}
          onClick={() => reopen.mutate(spec.id, { onError: (err) => toast.error(err.message) })}
        >
          Edit brief
        </Button>
      </div>
      <CollapsibleContent className="max-h-96 overflow-y-auto border-t px-4 py-3">
        <Markdown content={spec.brief ?? ''} />
      </CollapsibleContent>
    </Collapsible>
  )
}
