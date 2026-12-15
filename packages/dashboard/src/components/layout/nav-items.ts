import { FileText, LayoutGrid, Settings, type LucideIcon } from 'lucide-react'

export interface NavItem {
  title: string
  href: string
  icon: LucideIcon
}

/** The pages in the sidebar and, below `lg`, in the menu that replaces it. */
export const navItems: NavItem[] = [
  { title: 'Board', href: '/board', icon: LayoutGrid },
  { title: 'Specs', href: '/specs', icon: FileText },
]

export const bottomNavItems: NavItem[] = [
  { title: 'Settings', href: '/settings', icon: Settings },
]

export const isInSection = (pathname: string, href: string) =>
  pathname === href || pathname.startsWith(`${href}/`)
