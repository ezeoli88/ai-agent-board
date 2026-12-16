'use client'

import { useLocation } from '@tanstack/react-router'
import { useSpecUIStore } from '@/features/specs/stores/spec-ui-store'
import { useTaskUIStore } from '@/features/tasks/stores/task-ui-store'
import { isInSection } from './nav-items'

/** The main action of the section: New Spec inside Specs, New Task elsewhere. */
export function useCreateAction() {
  const { pathname } = useLocation()
  const openCreateTask = useTaskUIStore((state) => state.openCreateModal)
  const openCreateSpec = useSpecUIStore((state) => state.openCreateModal)

  // The specs workspace mounts the New Spec dialog on /specs and on
  // /specs/$specId alike, so it opens in place.
  return isInSection(pathname, '/specs')
    ? { label: 'New Spec', description: 'Create new spec', onCreate: openCreateSpec }
    : { label: 'New Task', description: 'Create new task', onCreate: openCreateTask }
}
