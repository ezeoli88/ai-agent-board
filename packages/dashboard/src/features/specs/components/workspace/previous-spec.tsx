'use client'

import { useState } from 'react'
import { ChevronDown } from 'lucide-react'
import { Button } from '@/components/ui/button'
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '@/components/ui/collapsible'
import { Markdown } from '@/components/shared/markdown'
import { cn } from '@/lib/utils'
import type { Spec } from '../../types'

/**
 * The spec text of a spec that is back in the refine stage (Edit brief), or that
 * is older than the stages: the user's edit when there is one, otherwise the
 * agent's. Read-only and collapsed: the refine agent does not use it. Nothing
 * when there is no such text.
 */
export function PreviousSpec({ spec }: { spec: Spec }) {
  const [open, setOpen] = useState(false)
  const text = [spec.final_spec, spec.draft_spec].find((candidate) => !!candidate?.trim())
  if (!text) return null

  return (
    <Collapsible open={open} onOpenChange={setOpen} className="rounded-lg border">
      <CollapsibleTrigger asChild>
        <Button type="button" variant="ghost" className="w-full justify-between px-4">
          <span className="text-sm font-medium">Previous spec</span>
          <ChevronDown
            className={cn('size-4 transition-transform motion-reduce:transition-none', open && 'rotate-180')}
            aria-hidden="true"
          />
        </Button>
      </CollapsibleTrigger>
      <CollapsibleContent className="max-h-96 overflow-y-auto border-t px-4 py-3">
        <Markdown content={text} />
      </CollapsibleContent>
    </Collapsible>
  )
}
