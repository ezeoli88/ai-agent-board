'use client'

import { useEffect } from 'react'
import { useRouter } from '@tanstack/react-router'
import { useRepos } from '@/features/repos/hooks/use-repos'
import { useRepoStore } from '@/features/repos/stores/repo-store'

export default function HomePage() {
  const router = useRouter()
  const { data: repos, isPending } = useRepos()
  const selectedRepoId = useRepoStore((s) => s.selectedRepoId)

  useEffect(() => {
    if (isPending) return
    // Without a list (the request failed) the selected repo still counts
    const hasRepo = repos ? repos.length > 0 : selectedRepoId !== null
    router.navigate({ to: hasRepo ? '/board' : '/repos' })
  }, [repos, isPending, selectedRepoId, router])

  return (
    <div className="flex min-h-screen items-center justify-center">
      <div className="size-8 animate-spin rounded-full border-4 border-primary border-t-transparent" />
    </div>
  )
}
