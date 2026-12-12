import { SpecsWorkspace } from '@/features/specs'
import { TaskDrawer } from '@/features/tasks/components'

export default function SpecsPage() {
  return (
    <>
      <SpecsWorkspace />
      {/* "View task" on a sent spec opens its task here, without leaving Specs. */}
      <TaskDrawer />
    </>
  )
}
