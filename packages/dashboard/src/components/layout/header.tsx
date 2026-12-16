'use client'

import { Link } from '@tanstack/react-router'
import { Plus, Layers, Settings } from 'lucide-react'
import { Button } from '@/components/ui/button'
import { MobileNav } from './mobile-nav'
import { ThemeToggle } from './theme-toggle'
import { useCreateAction } from './use-create-action'

export function Header() {
  const { label, description, onCreate } = useCreateAction()

  return (
    // The height is here, with the border: the pages below are `100vh - 56px` tall.
    <header className="sticky top-0 z-50 h-14 w-full border-b border-border bg-background/95 backdrop-blur supports-[backdrop-filter]:bg-background/60">
      <div className="flex h-full items-center px-4 md:px-6">
        {/* Menu, where the sidebar does not show */}
        <MobileNav />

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
            onClick={onCreate}
          >
            <Plus className="h-4 w-4" />
            <span>{label}</span>
          </Button>
          <Button
            size="icon"
            className="h-9 w-9 sm:hidden"
            onClick={onCreate}
            aria-label={description}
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
