'use client'

import { Link, useLocation, useNavigate } from '@tanstack/react-router'
import { Plus, Layers, Settings } from 'lucide-react'
import { Button } from '@/components/ui/button'
import { ThemeToggle } from './theme-toggle'
import { useTaskUIStore } from '@/features/tasks/stores/task-ui-store'
import { useSpecUIStore } from '@/features/specs/stores/spec-ui-store'

export function Header() {
  const { pathname } = useLocation()
  const navigate = useNavigate()
  const openCreateTask = useTaskUIStore((state) => state.openCreateModal)
  const openCreateSpec = useSpecUIStore((state) => state.openCreateModal)

  // In the Specs section the primary action creates a spec instead of a task.
  const inSpecs = pathname === '/specs' || pathname.startsWith('/specs/')
  const createLabel = inSpecs ? 'New Spec' : 'New Task'

  const handleCreate = () => {
    if (!inSpecs) {
      openCreateTask()
      return
    }
    // The New Spec dialog is mounted on the specs board only, so a spec's own
    // page goes back to the board, where the dialog opens.
    if (pathname !== '/specs') {
      navigate({ to: '/specs' })
    }
    openCreateSpec()
  }

  return (
    <header className="sticky top-0 z-50 w-full border-b border-border bg-background/95 backdrop-blur supports-[backdrop-filter]:bg-background/60">
      <div className="flex h-14 items-center px-4 md:px-6">
        {/* Logo */}
        <div className="flex items-center">
          <Link
            className="flex items-center gap-2 focus:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 rounded-md"
            to="/"
          >
            <Layers className="h-6 w-6 text-primary" aria-hidden="true" />
            <span className="font-bold text-lg hidden sm:inline-block">
              Agent Board
            </span>
          </Link>
        </div>

        {/* Right side actions */}
        <div className="ml-auto flex items-center gap-2">
          {/* Create button: New Task, or New Spec in the Specs section */}
          <Button
            size="sm"
            className="hidden sm:inline-flex items-center gap-2"
            onClick={handleCreate}
          >
            <Plus className="h-4 w-4" />
            <span>{createLabel}</span>
          </Button>
          <Button
            size="icon"
            className="h-9 w-9 sm:hidden"
            onClick={handleCreate}
            aria-label={inSpecs ? 'Create new spec' : 'Create new task'}
          >
            <Plus className="h-5 w-5" />
          </Button>

          {/* Settings */}
          <Button
            variant="ghost"
            size="icon"
            className="h-9 w-9"
            asChild
          >
            <Link to="/settings" aria-label="Settings">
              <Settings className="h-4 w-4" />
            </Link>
          </Button>

          {/* Theme toggle */}
          <ThemeToggle />
        </div>
      </div>
    </header>
  )
}
