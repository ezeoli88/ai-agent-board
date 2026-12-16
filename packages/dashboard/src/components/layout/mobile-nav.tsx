'use client'

import { useEffect } from 'react'
import { Link, useLocation } from '@tanstack/react-router'
import { Menu, Plus } from 'lucide-react'
import { cn } from '@/lib/utils'
import {
  Sheet,
  SheetContent,
  SheetHeader,
  SheetTitle,
  SheetTrigger,
} from '@/components/ui/sheet'
import { Button } from '@/components/ui/button'
import { useLayoutStore } from '@/stores/layout-store'
import { bottomNavItems, isInSection, navItems, type NavItem } from './nav-items'
import { useCreateAction } from './use-create-action'

/** Tailwind's `lg`, from where the sidebar shows instead. */
const SIDEBAR_WIDTH_QUERY = '(min-width: 64rem)'

/** The menu button of the header and the drawer it opens. Below `lg` they replace the sidebar. */
export function MobileNav() {
  const { pathname } = useLocation()
  const { isMobileNavOpen, setMobileNavOpen } = useLayoutStore()
  const { label, onCreate } = useCreateAction()

  // Closes when the page changes in any way, and when the header goes away
  useEffect(() => () => setMobileNavOpen(false), [pathname, setMobileNavOpen])

  // Closes when the window grows to where its button is hidden
  useEffect(() => {
    if (!isMobileNavOpen) return
    const sidebarWidth = window.matchMedia(SIDEBAR_WIDTH_QUERY)
    const handleChange = () => {
      if (sidebarWidth.matches) setMobileNavOpen(false)
    }
    sidebarWidth.addEventListener('change', handleChange)
    return () => sidebarWidth.removeEventListener('change', handleChange)
  }, [isMobileNavOpen, setMobileNavOpen])

  const handleCreate = () => {
    setMobileNavOpen(false)
    onCreate()
  }

  const renderNavItem = (item: NavItem) => {
    const isActive = isInSection(pathname, item.href)
    const Icon = item.icon

    return (
      <Link
        key={item.href}
        to={item.href}
        // Also for the page that is already open, where nothing else changes
        onClick={() => setMobileNavOpen(false)}
        className={cn(
          // Minimum touch target of 44px
          'flex min-h-[44px] items-center gap-3 rounded-md px-3 text-sm font-medium',
          'transition-colors duration-150',
          'focus:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2',
          isActive
            ? 'bg-accent text-accent-foreground'
            : 'text-foreground hover:bg-accent hover:text-accent-foreground active:bg-accent/80'
        )}
        aria-current={isActive ? 'page' : undefined}
      >
        <Icon className="h-5 w-5 shrink-0" aria-hidden="true" />
        <span className="truncate">{item.title}</span>
      </Link>
    )
  }

  return (
    <Sheet open={isMobileNavOpen} onOpenChange={setMobileNavOpen}>
      <SheetTrigger asChild>
        <Button variant="ghost" size="icon" className="-ml-2 mr-1 lg:hidden" aria-label="Open menu">
          <Menu className="h-5 w-5" aria-hidden="true" />
        </Button>
      </SheetTrigger>
      {/* Unmounted as soon as it closes, without its slide-out. While a modal sheet animates out,
          Radix keeps its overlay and `pointer-events: none` on the page, so a tap in those 300ms
          did nothing (the same fix as the task drawer's). */}
      {isMobileNavOpen && (
        <SheetContent side="left" className="w-[300px] gap-0 p-0" aria-describedby={undefined}>
          <SheetHeader className="border-b border-border px-4 py-4">
            <SheetTitle className="text-left">Navigation</SheetTitle>
          </SheetHeader>

          <div className="flex min-h-0 flex-1 flex-col">
            {/* Quick action */}
            <div className="p-3 border-b border-border">
              <Button onClick={handleCreate} className="w-full h-11" size="lg">
                <Plus className="h-5 w-5 mr-2" aria-hidden="true" />
                {label}
              </Button>
            </div>

            {/* Main navigation */}
            <nav className="min-h-0 flex-1 space-y-1 overflow-y-auto p-3" aria-label="Main navigation">
              <div className="mb-2 px-3 py-2">
                <h3 className="text-xs font-semibold uppercase tracking-wider text-muted-foreground">
                  Menu
                </h3>
              </div>
              {navItems.map(renderNavItem)}
            </nav>

            {/* Bottom navigation */}
            <div className="border-t border-border p-3 mt-auto">
              {bottomNavItems.map(renderNavItem)}
            </div>
          </div>
        </SheetContent>
      )}
    </Sheet>
  )
}
