import { SpecsWorkspace } from '@/features/specs'
import { TaskDrawer } from '@/features/tasks/components'

// Same screen as /specs: SpecsWorkspace reads $specId and opens that spec.
export default function SpecDetailPage() {
  return (
    <>
      <SpecsWorkspace />
      <TaskDrawer />
    </>
  )
}
