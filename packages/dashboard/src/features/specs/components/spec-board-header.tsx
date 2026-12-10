'use client'

import { useMemo } from 'react'
import { Link } from '@tanstack/react-router'
import { ArrowLeftRight, FolderGit2, FileText, Plus } from 'lucide-react'
import { Button } from '@/components/ui/button'
import { useRepos, useRepoStore } from '@/features/repos'
import { useSpecUIStore } from '../stores/spec-ui-store'

export function SpecBoardHeader() {
  const { data: repos } = useRepos()
  const selectedRepo = useRepoStore((s) => s.selectedRepo)
  const selectedRepoId = useRepoStore((s) => s.selectedRepoId)
  const openCreateModal = useSpecUIStore((s) => s.openCreateModal)

  const repo = useMemo(() => {
    if (selectedRepo) return selectedRepo
    if (selectedRepoId && repos) {
      return repos.find((r) => r.id === selectedRepoId) ?? repos[0] ?? null
    }
    return repos?.[0] ?? null
  }, [selectedRepo, selectedRepoId, repos])

  return (
    <header className="flex items-center justify-between">
      <div className="flex items-center gap-3">
        <div className="flex h-10 w-10 items-center justify-center rounded-lg bg-primary/10">
          <FileText className="h-5 w-5 text-primary" />
        </div>
        <div>
          <h1 className="text-xl font-semibold tracking-tight">Specs</h1>
          {repo && (
            <p className="flex items-center gap-1.5 text-sm text-muted-foreground">
              <FolderGit2 className="h-3.5 w-3.5" />
              {repo.name}
            </p>
          )}
        </div>
      </div>

      <div className="flex items-center gap-2">
        <Button size="sm" onClick={openCreateModal}>
          <Plus className="h-4 w-4 mr-1" />
          New Spec
        </Button>
        <Button variant="ghost" size="sm" asChild>
          <Link to="/repos">
            <ArrowLeftRight className="h-4 w-4 mr-1" />
            Cambiar repo
          </Link>
        </Button>
      </div>
    </header>
  )
}
