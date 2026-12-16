/**
 * Matches `---X_START--- … ---X_END---` for any `X` made of A-Z and `_`, from
 * the last START before the END: the agent may name the marker in its prose
 * first, and the text in between is not part of the block.
 */
const AGENT_BLOCK = /---([A-Z_]+)_START---(?:(?!---\1_START---)[\s\S])*?---\1_END---/g

/**
 * What a cut leaves at the end of a copy: a START marker and the text after it,
 * or a line with only the beginning of a marker. Claude Code's copy can have
 * its cost and duration, ` ($0.05, 12.3s)`, after the cut.
 */
const CUT_AGENT_BLOCK = /---[A-Z_]+_START---[\s\S]*$|(?:^|\n)---[A-Z_]*-{0,2}(?: \([^()\n]*\))?$/

/** Removes the machine-readable blocks agents append to their messages. */
export function stripAgentBlocks(text: string): string {
  return text.replace(AGENT_BLOCK, '').trim()
}

/**
 * Like {@link stripAgentBlocks}, and also removes a last block that has no END
 * marker, up to the end of the text. Only for the server's log copies of the
 * agent's text: it cuts them at a fixed length, usually inside the block. In
 * the full text a START marker with no END may be prose, so it is kept there.
 */
export function stripCutAgentBlocks(text: string): string {
  return stripAgentBlocks(text).replace(CUT_AGENT_BLOCK, '').trim()
}

/** The block that ends each run of a spec's card, from the last START before the END as in {@link AGENT_BLOCK}. */
const TASK_RESULT_BLOCK = /---TASK_RESULT_START---((?:(?!---TASK_RESULT_START---)[\s\S])*?)---TASK_RESULT_END---/g

/**
 * The `notes` of a `TASK_RESULT` block, or `null` when it has none that can be
 * read. As the server does, it accepts a code fence around the JSON.
 */
function taskResultNotes(content: string): string | null {
  const json = content.trim().replace(/^```[^\n]*\n([\s\S]*?)(?:```)?$/, '$1')
  try {
    const notes: unknown = JSON.parse(json)?.notes
    return (typeof notes === 'string' && notes.trim()) || null
  } catch {
    return null
  }
}

/**
 * Puts the `notes` of each `TASK_RESULT` block, which the agent writes for the
 * user, in the place of the block, unless the rest of the text already says
 * them. A block without readable notes stays: it may be the only trace of why
 * the run failed.
 */
export function taskResultsToNotes(text: string): string {
  const oneLine = (s: string) => s.replace(/\s+/g, ' ')
  const rest = oneLine(text.replace(TASK_RESULT_BLOCK, ''))
  return text
    .replace(TASK_RESULT_BLOCK, (block, content: string) => {
      const notes = taskResultNotes(content)
      if (notes === null) return block
      return rest.includes(oneLine(notes)) ? '' : notes
    })
    .trim()
}

/** A marker line of an agent that prints plain text, as the server logs it. */
const BLOCK_LINE = /^CLI: ---([A-Z_]+)_(START|END)---$/

/** How the server logs a line that reports what a tool returned. */
const TOOL_RESULT_PREFIX = 'Tool result: '

interface LogLine {
  level: string
  message: string
}

interface LineBlock<T> {
  name: string
  /** The `info` entries from the START line on. */
  entries: T[]
  ended: boolean
  hasToolResult: boolean
}

/**
 * Removes the blocks of an agent that prints plain text (Copilot): the server
 * logs each line as one `info` entry. Every `info` entry of a block goes, not
 * only the `CLI: ` ones, because a line like `* item` is logged as a tool call.
 * Other levels always stay.
 *
 * A block with no END yet is hidden too, or it would show while it is written.
 * But a START can also be a marker the agent printed before it went on working,
 * and that work must show. The blocks come after the agent's last tool call, so
 * a tool result after a START with no END means the run went on, and nothing
 * from that START is hidden. A list in a real block can look like a tool result
 * as well; that block shows until its END arrives.
 */
export function dropBlockLines<T extends LogLine>(logs: T[]): T[] {
  const blocks: LineBlock<T>[] = []
  let open: LineBlock<T> | undefined
  for (const entry of logs) {
    if (entry.level !== 'info') continue
    const marker = BLOCK_LINE.exec(entry.message)
    if (marker?.[2] === 'START') {
      open = { name: marker[1], entries: [entry], ended: false, hasToolResult: false }
      blocks.push(open)
    } else if (open) {
      open.entries.push(entry)
      if (marker?.[1] === open.name) {
        open.ended = true
        open = undefined
      } else if (entry.message.startsWith(TOOL_RESULT_PREFIX)) {
        open.hasToolResult = true
      }
    }
  }
  const hidden = new Set(blocks.filter((b) => b.ended || !b.hasToolResult).flatMap((b) => b.entries))
  return logs.filter((entry) => !hidden.has(entry))
}

/** Prefixes of the `info` logs in which the server repeats the agent's text. */
export const AGENT_MESSAGE_PREFIX = 'Agent: '
const AGENT_COPY_PREFIXES = [AGENT_MESSAGE_PREFIX, 'Result: ']

/**
 * The entry's text without the agent's machine-readable blocks, or `null` when
 * nothing else is left. Only text the agent wrote is cleaned: a tool line or
 * an error may quote a block, and there it is the information.
 */
function visibleText({ level, message }: LogLine): string | null {
  if (level === 'agent') return stripAgentBlocks(message) || null
  if (level !== 'info') return message
  const prefix = AGENT_COPY_PREFIXES.find((p) => message.startsWith(p))
  if (!prefix) return message
  const text = stripCutAgentBlocks(message.slice(prefix.length))
  return text ? prefix + text : null
}

/** The log of a run as the user reads it: without the agent's blocks, in every form the server logs them. */
export function stripLogBlocks<T extends LogLine>(logs: T[]): T[] {
  return dropBlockLines(logs).flatMap((entry) => {
    const message = visibleText(entry)
    return message === null ? [] : [{ ...entry, message }]
  })
}
