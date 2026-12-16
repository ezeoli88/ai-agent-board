import { describe, it, expect } from 'vitest'
import type { SpecLogEntry } from '@/features/specs/hooks/use-spec-sse'
import {
  dropBlockLines,
  stripAgentBlocks,
  stripCutAgentBlocks,
  stripLogBlocks,
  taskResultsToNotes,
} from '../strip-agent-blocks'

describe('stripAgentBlocks', () => {
  it('removes a state block and trims', () => {
    expect(
      stripAgentBlocks('Which provider?\n---REFINE_STATE_START---\n{}\n---REFINE_STATE_END---'),
    ).toBe('Which provider?')
  })

  it('leaves text without blocks unchanged', () => {
    expect(stripAgentBlocks('Plain text')).toBe('Plain text')
  })

  it('removes two blocks', () => {
    const text =
      'A\n---GENERATED_SPEC_START---\n# Spec\n---GENERATED_SPEC_END---\nB\n---GENERATED_TASKS_START---\n{"tasks":[]}\n---GENERATED_TASKS_END---'
    expect(stripAgentBlocks(text)).toBe('A\n\nB')
  })

  it('returns an empty string for text that is only a block', () => {
    expect(stripAgentBlocks('---VALIDATION_START---\n{"gaps":[]}\n---VALIDATION_END---')).toBe('')
  })

  it('keeps the prose between a marker named in it and the real block', () => {
    const prose = 'I will end with ---REFINE_STATE_START--- as asked.\n\nThe repo has no tests.'
    expect(stripAgentBlocks(`${prose}\n\n---REFINE_STATE_START---\n{}\n---REFINE_STATE_END---`)).toBe(prose)
  })

  it('keeps a Markdown rule in the middle of the text', () => {
    const text = 'Checked the repo.\n\n---\n\nNothing is missing.'
    expect(stripAgentBlocks(text)).toBe(text)
  })

  it('keeps a block without its END marker', () => {
    const text = 'A\n---REFINE_STATE_START---\n{"cat'
    expect(stripAgentBlocks(text)).toBe(text)
  })
})

describe('stripCutAgentBlocks', () => {
  it('removes a block cut off before its END marker', () => {
    expect(stripCutAgentBlocks('Checked the repo.\n---REFINE_STATE_START---\n{"cat')).toBe('Checked the repo.')
  })

  it('removes a block cut off inside its END marker', () => {
    expect(stripCutAgentBlocks('A\n---REFINE_STATE_START---\n{}\n---REFINE_ST')).toBe('A')
  })

  it.each([
    'A\n---REFINE_STA',
    'A\n---REFINE_STATE_START-',
    'A\n---',
    // Claude Code's result copy gets its cost and duration after the cut.
    'A\n---REFINE_STA ($0.0500, 12.3s)',
  ])('removes a START marker that was itself cut off: %j', (text) => {
    expect(stripCutAgentBlocks(text)).toBe('A')
  })

  it('removes a START marker cut off right after a complete block', () => {
    const text = '---GENERATED_SPEC_START---\n# Spec\n---GENERATED_SPEC_END---\n---GENERATED_TA'
    expect(stripCutAgentBlocks(text)).toBe('')
  })

  it('keeps a Markdown rule in the middle of the text', () => {
    const text = 'Checked the repo.\n\n---\n\nNothing is missing.'
    expect(stripCutAgentBlocks(text)).toBe(text)
  })

  it('removes a complete block and the cut one after it', () => {
    const text =
      'A\n---GENERATED_SPEC_START---\n# Spec\n---GENERATED_SPEC_END---\nB\n---GENERATED_TASKS_START---\n{"tasks":[{"id'
    expect(stripCutAgentBlocks(text)).toBe('A\n\nB')
  })

  it('keeps the text after a complete block', () => {
    expect(stripCutAgentBlocks('A\n---VALIDATION_START---\n{}\n---VALIDATION_END--- ($0.0500)')).toBe('A\n ($0.0500)')
  })

  it('leaves text without blocks unchanged', () => {
    expect(stripCutAgentBlocks('Plain text')).toBe('Plain text')
  })
})

describe('taskResultsToNotes', () => {
  const block = (content: string) => `---TASK_RESULT_START---\n${content}\n---TASK_RESULT_END---`
  const verdict = (notes: string) => JSON.stringify({ result: 'done', tests: 'pass', notes })
  const NOTES = 'Added the email.\nAlso touched mail.ts.'

  it('puts the notes in the place of the block', () => {
    expect(taskResultsToNotes(`Done.\n\n${block(verdict(NOTES))}`)).toBe(`Done.\n\n${NOTES}`)
    expect(taskResultsToNotes(block(verdict(` ${NOTES}\n`)))).toBe(NOTES)
  })

  // As the server reads it (`strip_code_fence` in `sdd_output.rs`)
  it.each([
    ['with an info string', `\`\`\`json\n${verdict(NOTES)}\n\`\`\``],
    ['without one', `\`\`\`\n${verdict(NOTES)}\n\`\`\``],
    ['never closed', `\`\`\`json\n${verdict(NOTES)}`],
  ])('reads JSON in a code fence %s', (_name, content) => {
    expect(taskResultsToNotes(block(content))).toBe(NOTES)
  })

  it('skips notes the message already says, whatever its line breaks', () => {
    const prose = 'Added the email.\n\nAlso touched mail.ts.'
    expect(taskResultsToNotes(`${prose}\n\n${block(verdict(NOTES))}`)).toBe(prose)
  })

  it.each([
    ['is not valid JSON', '{"result":"done",'],
    ['is JSON in a fence on one line, which the server refuses', `\`\`\`${verdict(NOTES)}\`\`\``],
    ['has no notes', '{"result":"done","tests":"pass"}'],
    ['has blank notes', verdict(' \n')],
    ['has notes that are not text', '{"result":"done","tests":"pass","notes":["a"]}'],
    ['is not an object', 'null'],
  ])('keeps a block that %s', (_name, content) => {
    const text = `Done.\n\n${block(content)}`
    expect(taskResultsToNotes(text)).toBe(text)
  })

  it('keeps the prose between a marker named in it and the real block', () => {
    const prose = 'I will end with ---TASK_RESULT_START--- as asked.\n\nThe repo has no tests.'
    expect(taskResultsToNotes(`${prose}\n\n${block(verdict(NOTES))}`)).toBe(`${prose}\n\n${NOTES}`)
  })

  it.each(['A\n---TASK_RESULT_START---\n{"res', '---REFINE_STATE_START---\n{}\n---REFINE_STATE_END---'])(
    'keeps what is not a whole block of a task run: %j',
    (text) => {
      expect(taskResultsToNotes(text)).toBe(text)
    },
  )
})

describe('dropBlockLines', () => {
  /** Entries from `message` (level `info`) or `[level, message]`. */
  function entries(...items: (string | [string, string])[]): SpecLogEntry[] {
    return items.map((item, i) => {
      const [level, message] = typeof item === 'string' ? ['info', item] : item
      return { id: String(i), timestamp: '2026-12-11T09:00:00Z', level, message }
    })
  }

  function left(...items: (string | [string, string])[]): string[] {
    return dropBlockLines(entries(...items)).map((entry) => entry.message)
  }

  it('drops the lines of a block, its markers included', () => {
    expect(
      left(
        'CLI: Checked the repo.',
        'CLI: ---REFINE_STATE_START---',
        'CLI: {"question":"Q?",',
        'CLI: "brief":null}',
        'CLI: ---REFINE_STATE_END---',
        'CLI: Bye',
      ),
    ).toEqual(['CLI: Checked the repo.', 'CLI: Bye'])
  })

  it('drops block lines the server took for tool calls', () => {
    expect(
      left(
        'Tool: Read README.md',
        'CLI: ---GENERATED_SPEC_START---',
        'CLI: # Spec',
        'Tool: The owner gets an email',
        'Tool result: a nested item',
        'CLI: ---GENERATED_SPEC_END---',
      ),
    ).toEqual(['Tool: Read README.md'])
  })

  it('keeps warn, error and agent entries inside a block', () => {
    expect(
      left(
        'CLI: ---VALIDATION_START---',
        ['warn', 'CLI stderr: slow'],
        ['error', 'Permission denied'],
        ['agent', 'Text'],
        'CLI: {}',
        'CLI: ---VALIDATION_END---',
      ),
    ).toEqual(['CLI stderr: slow', 'Permission denied', 'Text'])
  })

  it('switches to a block that starts while another is open', () => {
    expect(
      left(
        'CLI: ---GENERATED_SPEC_START---',
        'CLI: # Spec',
        'CLI: ---GENERATED_TASKS_START---',
        // Not the END of the block that is open now.
        'CLI: ---GENERATED_SPEC_END---',
        'CLI: {"tasks":[]}',
        'CLI: ---GENERATED_TASKS_END---',
        'CLI: Bye',
      ),
    ).toEqual(['CLI: Bye'])
  })

  it('hides a block that is still being written', () => {
    expect(left('CLI: Checked the repo.', 'CLI: ---REFINE_STATE_START---', 'CLI: {"question":')).toEqual([
      'CLI: Checked the repo.',
    ])
  })

  it('hides nothing for a START with no END when the run goes on', () => {
    const run = [
      'CLI: ---REFINE_STATE_START---',
      'CLI: Let me check one more file first.',
      'Tool: Read src/mail.ts',
      'Tool result: 40 lines read',
      'CLI: The mailer exists.',
    ]
    expect(left(...run)).toEqual(run)
    // Nor once the real block arrives.
    expect(left(...run, 'CLI: ---REFINE_STATE_START---', 'CLI: {}', 'CLI: ---REFINE_STATE_END---')).toEqual(run)
  })

  it('leaves a log without block lines as it is', () => {
    const run = ['Tool: Grep ---REFINE_STATE_START---', 'CLI: ends with ---REFINE_STATE_START--- later', 'CLI: Done']
    expect(left(...run)).toEqual(run)
  })
})

describe('stripLogBlocks', () => {
  it('cleans the text and keeps the rest of the entry', () => {
    const entry = { id: '1', timestamp: '2026-12-11T09:00:00Z', level: 'agent', message: 'Done.\n---X_START---\n{}\n---X_END---' }
    expect(stripLogBlocks([entry])).toEqual([{ ...entry, message: 'Done.' }])
  })
})
