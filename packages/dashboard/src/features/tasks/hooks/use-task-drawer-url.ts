'use client'

import { useEffect, useRef } from 'react'
import { useNavigate, useSearch } from '@tanstack/react-router'
import { toast } from 'sonner'
import { ApiClientError } from '@/lib/api-client'
import { setDrawerNavigator, useTaskUIStore } from '../stores/task-ui-store'
import { parseTaskParam } from '../utils/drawer-search'
import { useTask } from './use-task'

/**
 * Keeps the task drawer of the board in the URL (`/board?task=<id>`).
 *
 * The URL is the only source of truth while the board is mounted:
 * - `openDrawer` / `closeDrawer` of the task UI store navigate instead of setting
 *   the state, and the state (`drawerTaskId`, what `TaskDrawer` renders) follows
 *   the URL. So a reload or a pasted link opens the drawer, and a caller that
 *   only knows the store (a card, the command palette, a spec's chain) works
 *   unchanged.
 * - Opening pushes an entry, so Back closes the drawer. Closing, and moving to
 *   another task while one is open, replace the entry: Back never walks through
 *   a trail of drawers that were closed.
 *
 * A task that is not there (stale link, deleted) closes the drawer, drops the
 * param and tells the user.
 */
export function useTaskDrawerUrl(): void {
  const navigate = useNavigate()
  const { task } = useSearch({ strict: false }) as { task?: unknown }
  const taskId = parseTaskParam(task) ?? null
  const taskIdRef = useRef(taskId)
  taskIdRef.current = taskId

  // The navigator: store actions become URL changes
  useEffect(() => {
    setDrawerNavigator((nextTaskId) => {
      void navigate({
        to: '/board',
        search: (previous: Record<string, unknown>) => ({ ...previous, task: nextTaskId ?? undefined }),
        replace: nextTaskId === null || taskIdRef.current !== null,
      })
    })
    return () => {
      setDrawerNavigator(null)
      // Leaving the board must not leave its drawer open on the next page
      useTaskUIStore.setState({ drawerTaskId: null })
    }
  }, [navigate])

  // URL -> store
  useEffect(() => {
    useTaskUIStore.setState({ drawerTaskId: taskId })
  }, [taskId])

  // A link to a task that can't be opened
  const { data, failureReason, isError } = useTask(taskId ?? '')
  const openedTaskIdRef = useRef<string | null>(null)
  if (data) openedTaskIdRef.current = data.id
  const notFound = failureReason instanceof ApiClientError && failureReason.statusCode === 404
  // Not found is an answer: no need to wait for the retries. A task that was
  // opened and then deleted is not a bad link: its own flow already says so.
  const unreachable = taskId !== null && (notFound || isError) && openedTaskIdRef.current !== taskId
  useEffect(() => {
    if (!unreachable) return
    toast.error(notFound ? 'Task not found' : 'Could not open the task', {
      description: notFound ? 'It may have been deleted. Showing the board instead.' : undefined,
    })
    useTaskUIStore.getState().closeDrawer()
  }, [unreachable, notFound])
}
