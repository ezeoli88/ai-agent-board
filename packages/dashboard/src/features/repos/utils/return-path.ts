/**
 * The pages that need a repo, except the board, where choosing one goes anyway.
 * A closed list: the value comes from the URL of /repos, so it must never lead
 * out of the app.
 */
const RETURN_PATH = /^\/(specs(\/[\w-]+)?|diff\/[\w-]+|settings)$/

/** The page /repos sends the user back to after choosing a repo, or undefined for the board. */
export function toReturnPath(value: unknown): string | undefined {
  return typeof value === 'string' && RETURN_PATH.test(value) ? value : undefined
}
