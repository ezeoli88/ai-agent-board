'use client'

import { BoardView } from '@/features/board'
import { TaskDrawer } from '@/features/tasks/components'
import { useTaskDrawerUrl } from '@/features/tasks/hooks/use-task-drawer-url'

// CreateTaskDialog is mounted once, globally, in Providers. Mounting it here too
// rendered two dialogs on /board, both driven by the same store flag.
export default function BoardPage() {
  // The open task is in the URL: /board?task=<id>
  useTaskDrawerUrl()

  return (
    <>
      <div className="flex flex-col flex-1 animate-in fade-in duration-300">
        <BoardView />
      </div>
      <TaskDrawer />
    </>
  )
}
