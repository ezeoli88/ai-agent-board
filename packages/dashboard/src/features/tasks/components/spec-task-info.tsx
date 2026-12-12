'use client'

import { useSpecs } from '@/features/specs/hooks/use-specs'
import { shortSha } from '../utils/spec-chain'
import type { Task } from '../types'

interface SpecTaskInfoProps {
  task: Task
}

/** Extra detail for the cards of a spec chain; renders nothing for a standard task. */
export function SpecTaskInfo({ task }: SpecTaskInfoProps) {
  if (task.kind === 'spec_task') return <SpecTaskDetails task={task} />
  if (task.kind === 'spec_pr') return <SpecPrDetails task={task} />
  return null
}

function SpecTaskDetails({ task }: SpecTaskInfoProps) {
  return (
    <div className="space-y-2 text-sm">
      {task.commit_sha && (
        <p>
          <span className="text-muted-foreground">Commit </span>
          <code className="font-mono">{shortSha(task.commit_sha)}</code>
        </p>
      )}
      {task.touches.length > 0 && (
        <ul aria-label="Files this task touches" className="space-y-0.5 font-mono text-xs">
          {task.touches.map((file) => (
            <li key={file} className="break-all">
              {file}
            </li>
          ))}
        </ul>
      )}
      {task.extra_files.length > 0 && (
        <p className="break-all text-muted-foreground">Also changed: {task.extra_files.join(', ')}</p>
      )}
    </div>
  )
}

function SpecPrDetails({ task }: SpecTaskInfoProps) {
  const { data: specs } = useSpecs({ repository_id: task.repository_id ?? undefined })
  const spec = specs?.find((s) => s.id === task.spec_id)
  const verification = task.verification

  return (
    <div className="space-y-3 text-sm">
      {spec?.branch_name && (
        <p>
          Branch {spec.branch_name} · {spec.generated_tasks.length} tasks
        </p>
      )}
      {verification && (
        <section aria-label="Verification" className="space-y-1.5 rounded-md border p-3">
          <p className="font-medium">
            Verification: {verification.result} · Tests: {verification.tests}
          </p>
          {verification.notes && <p className="whitespace-pre-wrap text-muted-foreground">{verification.notes}</p>}
          {verification.dirty_files.length > 0 && (
            <ul aria-label="Uncommitted files" className="space-y-0.5 font-mono text-xs">
              {verification.dirty_files.map((file) => (
                <li key={file} className="break-all">
                  {file}
                </li>
              ))}
            </ul>
          )}
        </section>
      )}
    </div>
  )
}
