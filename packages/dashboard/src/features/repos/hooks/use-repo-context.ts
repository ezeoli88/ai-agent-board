'use client'

import { useEffect } from 'react'
import { useRepoStore } from '../stores/repo-store'
import { useEntityRepo } from './use-entity-repo'
import { useRepos } from './use-repos'
import { useRepo } from './use-repo'

/** `none`: no repo can be selected, the user has to choose one in /repos. */
export type RepoContextStatus = 'ready' | 'loading' | 'none'

/**
 * Decides which repo the pages inside MainLayout work with:
 *
 * 1. The repo of the spec or task in the URL, so a link to one always opens.
 * 2. The selected repo of this tab, which the store keeps across reloads.
 *
 * A repo that the server's list no longer has is never used, and is dropped when
 * it was the selected one. Only a fresh list can tell: while it loads, or if it
 * fails, the selected repo stays.
 */
export function useRepoContext(): { status: RepoContextStatus } {
  const { selectedRepoId, setSelectedRepoId, refreshSelectedRepo } = useRepoStore()
  const { data: repos, isPending, isFetching, isSuccess, isError } = useRepos()
  const { data: repoDetail } = useRepo(selectedRepoId)
  const entity = useEntityRepo()

  const isListed = (id: string) => repos?.some((repo) => repo.id === id) ?? false
  const isListFresh = isSuccess && !isFetching

  const isEntityRepoUsable = entity.repoId !== null && (isListed(entity.repoId) || (isError && !isFetching))
  const isSelectedRepoUsable = selectedRepoId !== null && (isListed(selectedRepoId) || !isListFresh)

  const repoId = isEntityRepoUsable ? entity.repoId : isSelectedRepoUsable ? selectedRepoId : null

  useEffect(() => {
    if (repoId !== selectedRepoId) setSelectedRepoId(repoId)
  }, [repoId, selectedRepoId, setSelectedRepoId])

  // Keeps the store's copy of the repo fresh. The list has it before its detail loads.
  const repo = repoDetail ?? repos?.find(({ id }) => id === selectedRepoId)
  useEffect(() => {
    if (repo) refreshSelectedRepo(repo)
  }, [repo, refreshSelectedRepo])

  // With none selected yet, the pages wait until the store has it.
  if (repoId !== null) return { status: selectedRepoId === null ? 'loading' : 'ready' }
  // The entity's repo can be one that is missing only from the list being refreshed.
  const isWaiting = isPending || entity.isPending || (entity.repoId !== null && isFetching)
  return { status: isWaiting ? 'loading' : 'none' }
}
