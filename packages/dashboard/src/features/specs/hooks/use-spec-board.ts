import { useMemo } from 'react'
import { useSpecs } from './use-specs'
import { useTasks } from '@/features/tasks/hooks/use-tasks'
import { useRepoStore } from '@/features/repos/stores/repo-store'
import { SPEC_BOARD_COLUMNS, deriveSpecBoardStatus, deriveSpecResultState, SpecWithBoardStatus, getSpecBoardColumnId, SpecBoardColumnId } from '../types/board'
import type { Task } from '@/features/tasks/types'

export function useSpecBoard() {
  const selectedRepoId = useRepoStore((s) => s.selectedRepoId)

  const {
    data: specs = [],
    isLoading: isSpecsLoading,
    isError: isSpecsError,
    error: specsError,
    refetch: refetchSpecs,
    isFetching: isSpecsFetching,
  } = useSpecs({ repository_id: selectedRepoId ?? undefined })

  const {
    data: tasks = [],
    isLoading: isTasksLoading,
    isError: isTasksError,
    error: tasksError,
    refetch: refetchTasks,
    isFetching: isTasksFetching,
  } = useTasks({ repository_id: selectedRepoId ?? undefined })

  const { columns, enrichedSpecs } = useMemo(() => {
    const tasksById = new Map<string, Task>()
    tasks.forEach(task => {
      tasksById.set(task.id, task)
    })

    const enriched: SpecWithBoardStatus[] = specs.map(spec => {
      const linkedTask = spec.task_id ? tasksById.get(spec.task_id) : undefined
      const boardStatus = deriveSpecBoardStatus(spec)
      const resultState = deriveSpecResultState(spec, linkedTask)
      
      return {
        ...spec,
        boardStatus,
        resultState,
        linkedTask,
        linkedTaskMissing: !!spec.task_id && !linkedTask
      }
    })

    const columnsMap = new Map<SpecBoardColumnId, SpecWithBoardStatus[]>()
    SPEC_BOARD_COLUMNS.forEach(col => {
      columnsMap.set(col.id, [])
    })

    enriched.forEach(spec => {
      const columnId = getSpecBoardColumnId(spec.boardStatus)
      if (columnsMap.has(columnId)) {
        columnsMap.get(columnId)!.push(spec)
      }
    })

    const columnsWithSpecs = SPEC_BOARD_COLUMNS.map(col => ({
      ...col,
      specs: columnsMap.get(col.id) || []
    }))

    return { columns: columnsWithSpecs, enrichedSpecs: enriched }
  }, [specs, tasks])

  const isLoading = isSpecsLoading || isTasksLoading
  const isError = isSpecsError || isTasksError
  const error = specsError || tasksError
  const isFetching = isSpecsFetching || isTasksFetching
  const refetch = () => {
    refetchSpecs()
    refetchTasks()
  }

  return {
    columns,
    specs: enrichedSpecs,
    isLoading,
    isError,
    error,
    refetch,
    isFetching,
  }
}
