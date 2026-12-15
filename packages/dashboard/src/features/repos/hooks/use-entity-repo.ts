'use client'

import { useParams, useSearch } from '@tanstack/react-router'
import { useSpec } from '@/features/specs/hooks/use-spec'
import { useTask } from '@/features/tasks/hooks/use-task'
import { parseTaskParam } from '@/features/tasks/utils/drawer-search'
import { ApiClientError } from '@/lib/api-client'

interface EntityRepo {
  /** Null on the other pages, while it loads, and when it could not be loaded. */
  repoId: string | null
  isPending: boolean
}

/**
 * The repo of the spec or the task in the URL (`/specs/$specId`, `/diff/$taskId`,
 * and the task of an open drawer, `/board?task=<id>`), so a link to one of
 * another repo switches the board to it instead of opening a task that the board
 * does not list. These are the queries of those pages, so each one is still
 * fetched once.
 */
export function useEntityRepo(): EntityRepo {
  const { specId, taskId: diffTaskId } = useParams({ strict: false })
  const { task: drawerTask } = useSearch({ strict: false }) as { task?: unknown }
  const taskId = diffTaskId ?? parseTaskParam(drawerTask)
  const spec = useSpec(specId ?? null)
  const task = useTask(taskId ?? '')

  if (!specId && !taskId) return { repoId: null, isPending: false }

  const { data, isPending, failureReason } = specId ? spec : task
  // Not found is an answer: no need to wait for the retries.
  const isNotFound = failureReason instanceof ApiClientError && failureReason.statusCode === 404
  return { repoId: data?.repository_id || null, isPending: isPending && !isNotFound }
}
