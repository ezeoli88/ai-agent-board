'use client'

import { Loader2 } from 'lucide-react'
import { useSpecs } from '@/features/specs/hooks/use-specs'

interface ChainBannerProps {
  repositoryId: string | undefined
}

/** Warns while a spec chain runs in the selected repository's checkout. */
export function ChainBanner({ repositoryId }: ChainBannerProps) {
  // Without a selected repository there is no checkout to warn about (and no query to run).
  if (!repositoryId) return null
  return <RunningChainNotice repositoryId={repositoryId} />
}

function RunningChainNotice({ repositoryId }: { repositoryId: string }) {
  const { data: specs } = useSpecs({ repository_id: repositoryId })
  const running = specs?.find(
    (s) => s.repository_id === repositoryId && s.stage === 'sent' && s.status === 'generating',
  )
  if (!running) return null

  return (
    <div
      role="status"
      className="flex items-center gap-2 rounded-lg border border-amber-500/40 bg-amber-500/10 px-4 py-2 text-sm"
    >
      <Loader2 className="h-4 w-4 shrink-0 animate-spin" aria-hidden="true" />
      <span>
        Running in your checkout · branch {running.branch_name} · don&apos;t edit this repo until it finishes
      </span>
    </div>
  )
}
