/**
 * The task of a `?task=<id>` search param, or undefined when there is none.
 *
 * The router parses a value that looks like a number or a boolean into one, so
 * an id such as `12345` or `1e5` arrives as a number. Ids are strings.
 */
export function parseTaskParam(value: unknown): string | undefined {
  if (typeof value !== 'string' && typeof value !== 'number') return undefined
  const id = String(value).trim()
  return id === '' ? undefined : id
}
