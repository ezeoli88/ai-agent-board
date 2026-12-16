import type { Spec } from '../types'

/** The text of the spec: the user's edit when there is one, otherwise the agent's. */
export function specText(spec: Spec): string {
  return spec.final_spec ?? spec.draft_spec ?? ''
}
