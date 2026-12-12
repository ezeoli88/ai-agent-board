'use client'

import { useMemo } from 'react'
import { AlertCircle } from 'lucide-react'
import { ScrollArea } from '@/components/ui/scroll-area'
import { Skeleton } from '@/components/ui/skeleton'
import { useRepoStore } from '@/features/repos/stores/repo-store'
import { useSpecs } from '../../hooks/use-specs'
import { isActiveStage } from '../../lib/stage'
import type { Spec } from '../../types'
import { SpecListRow } from './spec-list-row'

interface SpecListPanelProps {
  selectedSpecId: string | null
  onSelect: (id: string) => void
}

const byUpdatedDesc = (a: Spec, b: Spec) => b.updated_at.localeCompare(a.updated_at)

interface GroupProps {
  label: string
  specs: Spec[]
  selectedSpecId: string | null
  onSelect: (id: string) => void
}

function SpecGroup({ label, specs, selectedSpecId, onSelect }: GroupProps) {
  if (specs.length === 0) return null
  return (
    <div role="group" aria-label={label} className="space-y-1">
      <h3 className="px-3 pt-2 text-xs font-medium uppercase tracking-wide text-muted-foreground">{label}</h3>
      {specs.map((spec) => (
        <SpecListRow key={spec.id} spec={spec} selected={spec.id === selectedSpecId} onSelect={onSelect} />
      ))}
    </div>
  )
}

export function SpecListPanel({ selectedSpecId, onSelect }: SpecListPanelProps) {
  const selectedRepoId = useRepoStore((s) => s.selectedRepoId)
  const { data: specs = [], isLoading, isError } = useSpecs({ repository_id: selectedRepoId ?? undefined })

  const { active, sent } = useMemo(() => {
    const sorted = [...specs].sort(byUpdatedDesc)
    return {
      active: sorted.filter(isActiveStage),
      sent: sorted.filter((s) => !isActiveStage(s)),
    }
  }, [specs])

  if (!selectedRepoId) {
    return <p className="p-4 text-sm text-muted-foreground">Select a repository to view specs.</p>
  }

  if (isLoading) {
    return (
      <div className="space-y-2 p-2" aria-busy="true">
        {Array.from({ length: 4 }).map((_, i) => (
          <Skeleton key={i} className="h-16 w-full" />
        ))}
      </div>
    )
  }

  if (isError) {
    return (
      <div role="alert" className="flex items-center gap-2 p-4 text-sm text-destructive">
        <AlertCircle className="h-4 w-4" />
        Failed to load specs
      </div>
    )
  }

  if (specs.length === 0) {
    return <p className="p-4 text-sm text-muted-foreground">No specs yet. Create one with New Spec.</p>
  }

  return (
    <ScrollArea className="h-full">
      <nav aria-label="Specs" className="space-y-3 p-2">
        <SpecGroup label="Active" specs={active} selectedSpecId={selectedSpecId} onSelect={onSelect} />
        <SpecGroup label="Implementation" specs={sent} selectedSpecId={selectedSpecId} onSelect={onSelect} />
      </nav>
    </ScrollArea>
  )
}
