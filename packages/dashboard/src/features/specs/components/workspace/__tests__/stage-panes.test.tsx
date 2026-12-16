import { readFileSync } from 'node:fs'
import { useState } from 'react'
import { describe, expect, it } from 'vitest'
import { render, screen, userEvent, within } from '@/test/test-utils'
import { PaneScroll, StagePanes, type StageTab } from '../stage-panes'

function Panes({ opensOn = 'chat', mark }: { opensOn?: StageTab; mark?: string }) {
  const [tab, setTab] = useState<StageTab>(opensOn)
  return (
    <StagePanes
      tab={tab}
      onTabChange={setTab}
      documentLabel="Brief"
      documentMark={mark}
      chat={(openDocument) => (
        <>
          <input aria-label="Answer" />
          <button type="button" onClick={openDocument}>
            Open the brief
          </button>
        </>
      )}
      document={<input aria-label="Edit" />}
    />
  )
}

const chatTab = () => screen.getByRole('tab', { name: 'Chat' })
const documentTab = () => screen.getByRole('tab', { name: /^Brief/ })

describe('StagePanes', () => {
  it('has the chat first and the document second, each in its own pane', () => {
    render(<Panes />)
    const [chat, brief] = screen.getAllByRole('tabpanel')
    expect(chat).toHaveAccessibleName('Chat')
    expect(within(chat).getByRole('textbox', { name: 'Answer' })).toBeInTheDocument()
    expect(brief).toHaveAccessibleName('Brief')
    expect(within(brief).getByRole('textbox', { name: 'Edit' })).toBeInTheDocument()
  })

  it.each<StageTab>(['chat', 'document'])('opens on the %s when told to', (opensOn) => {
    render(<Panes opensOn={opensOn} />)
    expect(chatTab()).toHaveAttribute('aria-selected', String(opensOn === 'chat'))
    expect(documentTab()).toHaveAttribute('aria-selected', String(opensOn === 'document'))
  })

  // jsdom applies no CSS: these classes are all that hides a pane or the tabs.
  describe('what the panel shows', () => {
    it('is one pane in a narrow panel: the one whose tab is selected', async () => {
      const user = userEvent.setup()
      render(<Panes />)
      const [chat, brief] = screen.getAllByRole('tabpanel')
      for (const pane of [chat, brief]) expect(pane).toHaveClass('flex', 'data-[state=inactive]:hidden')
      expect(chat).toHaveAttribute('data-state', 'active')
      expect(brief).toHaveAttribute('data-state', 'inactive')

      await user.click(documentTab())
      expect(chat).toHaveAttribute('data-state', 'inactive')
      expect(brief).toHaveAttribute('data-state', 'active')
    })

    it('is both panes and no tabs in a wide one', () => {
      render(<Panes />)
      for (const pane of screen.getAllByRole('tabpanel')) {
        expect(pane).toHaveClass('@panes:data-[state=inactive]:flex')
        expect(pane.closest('.\\@container')).not.toBeNull()
      }
      expect(screen.getByRole('tablist').parentElement).toHaveClass('@panes:hidden')
    })

    // Without it, Tailwind drops every `@panes:` class and says nothing.
    it('changes at a width that the theme defines', () => {
      expect(readFileSync('src/app/globals.css', 'utf8')).toMatch(/--container-panes: \d+rem;/)
    })
  })

  it('keeps what was typed in both panes when the tab changes', async () => {
    const user = userEvent.setup()
    render(<Panes />)
    const answer = screen.getByRole('textbox', { name: 'Answer' })
    const edit = screen.getByRole('textbox', { name: 'Edit' })
    await user.type(answer, 'Half an ans')

    await user.click(documentTab())
    await user.type(edit, 'My edit')
    await user.click(chatTab())

    expect(screen.getByRole('textbox', { name: 'Answer' })).toBe(answer)
    expect(answer).toHaveValue('Half an ans')
    expect(screen.getByRole('textbox', { name: 'Edit' })).toBe(edit)
    expect(edit).toHaveValue('My edit')
  })

  it('changes tab with the arrow keys', async () => {
    const user = userEvent.setup()
    render(<Panes />)
    await user.tab()
    expect(chatTab()).toHaveFocus()

    await user.keyboard('{ArrowRight}')
    expect(documentTab()).toHaveFocus()
    expect(documentTab()).toHaveAttribute('aria-selected', 'true')
  })

  it('marks the document tab without opening it', () => {
    const { rerender } = render(<Panes />)
    expect(documentTab()).toHaveAccessibleName('Brief')

    rerender(<Panes mark="Ready" />)
    expect(documentTab()).toHaveAccessibleName('Brief Ready')
    expect(chatTab()).toHaveAttribute('aria-selected', 'true')
  })

  // That button is in the pane that gets hidden, and the focus would be lost with it.
  it('moves the focus to the document tab when a button in the chat opens the document', async () => {
    const user = userEvent.setup()
    render(<Panes />)
    await user.click(screen.getByRole('button', { name: 'Open the brief' }))
    expect(documentTab()).toHaveAttribute('aria-selected', 'true')
    expect(documentTab()).toHaveFocus()
  })
})

describe('PaneScroll', () => {
  it('can be reached and scrolled with the keyboard', async () => {
    const user = userEvent.setup()
    render(<PaneScroll aria-label="Brief details">Text</PaneScroll>)
    await user.tab()
    expect(screen.getByRole('region', { name: 'Brief details' })).toHaveFocus()
  })
})
