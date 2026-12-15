'use client'

import { useEffect } from 'react'
import { useRouter } from '@tanstack/react-router'
import { Header } from './header'
import { Sidebar } from './sidebar'
import { LoadingPage } from '@/components/shared/loading-page'
import { useRepoContext } from '@/features/repos/hooks/use-repo-context'
import { toReturnPath } from '@/features/repos/utils/return-path'
import { cn } from '@/lib/utils'
import { useLayoutStore } from '@/stores/layout-store'

interface MainLayoutProps {
  children: React.ReactNode
}

export function MainLayout({ children }: MainLayoutProps) {
  const router = useRouter()
  const { status } = useRepoContext()
  const { isSidebarCollapsed } = useLayoutStore()

  // Without a repo the user chooses one in /repos, and comes back to this page
  useEffect(() => {
    if (status !== 'none') return
    const { pathname } = router.state.location
    if (pathname === '/repos') return // Already on the way
    router.navigate({ to: '/repos', search: { from: toReturnPath(pathname) }, replace: true })
  }, [status, router])

  return (
    <div className="relative min-h-screen bg-gradient-page">
      <Header />
      <div className="flex">
        <Sidebar />
        <main
          id="main-content"
          tabIndex={-1}
          aria-label="Main content"
          className={cn(
            'flex flex-col flex-1 min-w-0 min-h-[calc(100vh-56px)]',
            // The sidebar only shows from `lg`
            isSidebarCollapsed ? 'lg:ml-16' : 'lg:ml-[280px]',
          )}
          style={{ transition: 'margin-left 0.2s ease' }}
        >
          <div className="flex flex-col flex-1 w-full py-6 px-4 md:px-6 lg:px-8">
            {/* Every page shows the data of one repo */}
            {status === 'ready' ? children : <LoadingPage />}
          </div>
        </main>
      </div>
    </div>
  )
}
