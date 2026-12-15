'use client'

import { Link, useNavigate, useParams } from '@tanstack/react-router'
import { ArrowLeft, FileText, FolderGit2 } from 'lucide-react'
import { Button } from '@/components/ui/button'
import { cn } from '@/lib/utils'
import { useRepoStore } from '@/features/repos/stores/repo-store'
import { CreateSpecDialog } from '../create-spec-dialog'
import { SpecListPanel } from './spec-list-panel'
import { SpecPanel } from './spec-panel'

/**
 * Specs screen for `/specs` and `/specs/$specId`: the list on the left, the
 * open spec on the right. The route param is the selection, so a spec can be
 * linked to and the browser's back button moves between specs.
 *
 * Below `md` only one side shows: the list when nothing is selected, the open
 * spec (with a way back) when one is.
 */
export function SpecsWorkspace() {
  const { specId } = useParams({ strict: false })
  const navigate = useNavigate()
  const selectedSpecId = specId ?? null
  // MainLayout keeps the selected repo object in sync with the server
  const repoName = useRepoStore((s) => s.selectedRepo?.name)

  const handleSelect = (id: string) => {
    navigate({ to: '/specs/$specId', params: { specId: id } })
  }

  return (
    <>
      {/* Negate main's padding so both columns run edge to edge and scroll on their own. */}
      <div className="-mx-4 -my-6 flex h-[calc(100vh-56px)] min-h-0 md:-mx-6 lg:-mx-8">
        <div
          className={cn(
            'min-h-0 w-full shrink-0 flex-col border-border md:flex md:w-80 md:border-r',
            selectedSpecId ? 'hidden' : 'flex',
          )}
        >
          <div className="flex shrink-0 items-baseline justify-between gap-3 border-b border-border px-4 py-3">
            <h1 className="text-sm font-semibold">Specs</h1>
            {repoName && (
              <span className="flex min-w-0 items-center gap-1.5 text-xs text-muted-foreground">
                <FolderGit2 className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                <span className="truncate">{repoName}</span>
              </span>
            )}
          </div>
          <div className="min-h-0 flex-1">
            <SpecListPanel selectedSpecId={selectedSpecId} onSelect={handleSelect} />
          </div>
        </div>

        <section
          aria-label={selectedSpecId ? 'Open spec' : undefined}
          className={cn('min-h-0 min-w-0 flex-1 flex-col md:flex', selectedSpecId ? 'flex' : 'hidden')}
        >
          {selectedSpecId ? (
            <>
              <div className="shrink-0 border-b border-border px-2 py-1.5 md:hidden">
                <Button variant="ghost" size="sm" asChild>
                  <Link to="/specs">
                    <ArrowLeft className="h-4 w-4" aria-hidden="true" />
                    Back to specs
                  </Link>
                </Button>
              </div>
              {/* key: switching specs starts from a fresh panel (edit modes, unsaved edits). */}
              <SpecPanel key={selectedSpecId} specId={selectedSpecId} />
            </>
          ) : (
            <div className="flex flex-1 flex-col items-center justify-center gap-2 p-6 text-center">
              <FileText className="h-8 w-8 text-muted-foreground/60" aria-hidden="true" />
              <p className="text-sm text-muted-foreground">Select a spec or create a new one.</p>
            </div>
          )}
        </section>
      </div>
      <CreateSpecDialog />
    </>
  )
}
