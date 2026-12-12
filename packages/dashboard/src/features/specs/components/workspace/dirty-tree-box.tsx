'use client'

const MAX_FILES = 20

interface DirtyTreeBoxProps {
  /** Paths with uncommitted changes in the checkout (from the 409 `details.files`). */
  files: string[]
  /** What the user does next; the notice reads "...then {action}." Defaults to "click Start coding again". */
  action?: string
}

/** Inline notice for a 409 DIRTY_TREE: lists up to 20 files, then "and {n} more". */
export function DirtyTreeBox({ files, action = 'click Start coding again' }: DirtyTreeBoxProps) {
  const shown = files.slice(0, MAX_FILES)
  const hidden = files.length - shown.length
  return (
    <div role="alert" className="space-y-2 rounded-md border border-destructive/40 bg-destructive/5 p-3 text-sm">
      <p>Your checkout has uncommitted changes. Commit or stash them, then {action}.</p>
      {shown.length > 0 && (
        <ul aria-label="Uncommitted files" className="space-y-0.5 font-mono text-xs">
          {shown.map((file) => (
            <li key={file} className="break-all">
              {file}
            </li>
          ))}
        </ul>
      )}
      {hidden > 0 && <p className="text-muted-foreground">and {hidden} more</p>}
    </div>
  )
}
