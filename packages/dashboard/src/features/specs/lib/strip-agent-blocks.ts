/** Matches `---X_START--- … ---X_END---` for any `X` made of A-Z and `_`. */
const AGENT_BLOCK = /---([A-Z_]+)_START---[\s\S]*?---\1_END---/g

/** Removes the machine-readable blocks agents append to their messages. */
export function stripAgentBlocks(text: string): string {
  return text.replace(AGENT_BLOCK, '').trim()
}
