'use client'

import { Plus } from 'lucide-react'
import { Button } from '@/components/ui/button'
import { ScrollArea } from '@/components/ui/scroll-area'
import { cn } from '@/lib/utils'
import type { SpecBoardColumnConfig, SpecWithBoardStatus } from '../types/board'
import { SpecBoardCard } from './spec-board-card'
import { useSpecUIStore } from '../stores/spec-ui-store'

interface SpecBoardColumnProps {
  config: SpecBoardColumnConfig & { specs: SpecWithBoardStatus[] }
}

export function SpecBoardColumn({ config }: SpecBoardColumnProps) {
  const { id, title, specs } = config
  const count = specs.length
  const openCreateModal = useSpecUIStore((state) => state.openCreateModal)

  return (
    <div
      className={cn(
        'flex h-full min-w-[280px] max-w-[320px] flex-col rounded-lg border',
        'transition-[box-shadow,background-color] duration-200'
      )}
    >
      <div className="flex items-center justify-between px-3 py-2.5 border-b border-inherit">
        <div className="flex items-center gap-2">
          <h3 className="text-sm font-semibold">{title}</h3>
          <span
            className={cn(
              'inline-flex h-5 min-w-5 items-center justify-center rounded-full px-1.5 text-xs font-medium',
              'bg-secondary text-secondary-foreground'
            )}
          >
            {count}
          </span>
        </div>
        {id === 'draft' && (
          <Button
            variant="ghost"
            size="icon"
            className="h-6 w-6"
            onClick={openCreateModal}
            aria-label="New spec"
          >
            <Plus className="h-4 w-4" />
          </Button>
        )}
      </div>

      <ScrollArea className="flex-1 p-2">
        <div className="space-y-2 pb-2">
          {specs.length === 0 ? (
            <div className="flex h-20 items-center justify-center rounded-md border border-dashed border-muted-foreground/25">
              <p className="text-xs text-muted-foreground">No specs</p>
            </div>
          ) : (
            specs.map((spec) => <SpecBoardCard key={spec.id} spec={spec} />)
          )}
        </div>
      </ScrollArea>
    </div>
  )
}

export function SpecBoardColumnSkeleton() {
  return (
    <div className="flex h-full min-w-[280px] max-w-[320px] flex-col rounded-lg border bg-muted/30 animate-pulse">
      <div className="flex items-center justify-between px-3 py-2.5 border-b">
        <div className="flex items-center gap-2">
          <div className="h-4 w-20 rounded bg-muted" />
          <div className="h-5 w-5 rounded-full bg-muted" />
        </div>
      </div>
      <div className="flex-1 p-2 space-y-2">
        <div className="h-24 rounded-lg bg-muted" />
        <div className="h-24 rounded-lg bg-muted" />
        <div className="h-24 rounded-lg bg-muted" />
      </div>
    </div>
  )
}
