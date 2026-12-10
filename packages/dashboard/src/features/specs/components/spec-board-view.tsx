'use client'

import { AlertCircle, RefreshCw } from 'lucide-react'
import { Button } from '@/components/ui/button'
import { ScrollArea, ScrollBar } from '@/components/ui/scroll-area'
import { SpecBoardHeader } from './spec-board-header'
import { SpecBoardColumn, SpecBoardColumnSkeleton } from './spec-board-column'
import { useSpecBoard } from '../hooks/use-spec-board'
import { useRepoStore } from '@/features/repos'

export function SpecBoardView() {
  const selectedRepoId = useRepoStore((s) => s.selectedRepoId)
  const { columns, isLoading, isError, error, refetch, isFetching } = useSpecBoard()

  if (!selectedRepoId) {
    return (
      <div className="flex h-full flex-col gap-4">
        <SpecBoardHeader />
        <div className="flex flex-1 items-center justify-center">
          <p className="text-muted-foreground">Select a repository to view specs.</p>
        </div>
      </div>
    )
  }

  return (
    <div className="flex flex-col flex-1 gap-6">
      <SpecBoardHeader />

      {/* Error state */}
      {isError && (
        <div className="flex flex-col items-center justify-center gap-4 rounded-lg border border-destructive/50 bg-destructive/10 p-8 shrink-0">
          <AlertCircle className="h-8 w-8 text-destructive" />
          <div className="text-center">
            <h3 className="font-semibold text-destructive">Failed to load specs</h3>
            <p className="text-sm text-muted-foreground">
              {error instanceof Error ? error.message : 'An unexpected error occurred'}
            </p>
          </div>
          <Button
            variant="outline"
            size="sm"
            onClick={() => refetch()}
            disabled={isFetching}
            className="gap-2"
          >
            <RefreshCw className={`h-4 w-4 ${isFetching ? 'animate-spin' : ''}`} />
            Retry
          </Button>
        </div>
      )}

      {/* Board Layout */}
      <div className="flex flex-1 gap-4 overflow-x-auto pb-4 -mx-4 px-4 md:-mx-6 md:px-6">
        {isLoading ? (
          // Loading skeleton
          Array.from({ length: 4 }).map((_, i) => (
            <SpecBoardColumnSkeleton key={i} />
          ))
        ) : (
          // Actual columns
          columns.map((col) => (
            <SpecBoardColumn key={col.id} config={col} />
          ))
        )}
      </div>
    </div>
  )
}
