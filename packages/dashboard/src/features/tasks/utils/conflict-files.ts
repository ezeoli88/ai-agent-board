/** Reads `task.conflict_files`, a JSON array of paths stored as text. Anything else reads as no files. */
export function parseConflictFiles(raw: string | null | undefined): string[] {
  if (!raw) return []
  try {
    const parsed: unknown = JSON.parse(raw)
    return Array.isArray(parsed) ? parsed.filter((file): file is string => typeof file === 'string') : []
  } catch {
    return []
  }
}
