import { describe, expect, it, vi } from 'vitest'
import { reloadDrafts } from '@/test/reload-drafts'
import { useDraftStore } from '../draft-store'

const store = () => useDraftStore.getState()
const saved = () => JSON.parse(sessionStorage.getItem('dash-agent-drafts') ?? 'null')?.state

describe('draft store', () => {
  it('keeps each text under its key, also after a reload, and only in this tab', async () => {
    store().setText('spec-refine:s1', 'EUR')
    store().setText('spec-adjust:s1', 'Split T002')
    store().setText('spec-refine:s2', 'Stripe')

    await reloadDrafts()
    expect(store().texts).toEqual({
      'spec-refine:s1': 'EUR',
      'spec-adjust:s1': 'Split T002',
      'spec-refine:s2': 'Stripe',
    })
    expect(localStorage.getItem('dash-agent-drafts')).toBeNull()
  })

  it('saves no empty text and no empty list of files', () => {
    store().setText('spec-refine:s1', 'E')
    store().setText('spec-refine:s1', '')
    store().setFiles('new-spec:r1', [{ name: 'notes.md', file: new File(['x'], 'notes.md') }])
    store().setFiles('new-spec:r1', [])
    expect(saved()).toEqual({ texts: {}, files: {} })
  })

  it('keeps the files in memory, and only their names after a reload', async () => {
    const file = new File(['x'], 'notes.md')
    store().setFiles('new-spec:r1', [{ name: 'notes.md', file }])
    expect(store().files['new-spec:r1'][0].file).toBe(file)

    await reloadDrafts()
    expect(store().files).toEqual({ 'new-spec:r1': [{ name: 'notes.md' }] })
  })

  it.each([
    ['all of it', 'EUR', ''],
    ['what was typed after it stays', 'EUR or USD', 'or USD'],
    ['a text that is another one stays', 'USD', 'USD'],
  ])('takes out what was sent: %s', (_, current, left) => {
    store().setText('spec-refine:s1', current)
    store().setText('spec-refine:s2', 'EUR')
    store().removeSent('spec-refine:s1', 'EUR')
    expect(store().texts['spec-refine:s1'] ?? '').toBe(left)
    expect(store().texts['spec-refine:s2']).toBe('EUR')
  })

  it('discards a text with its files, and nothing else', () => {
    store().setText('new-spec:r1', 'Idea')
    store().setFiles('new-spec:r1', [{ name: 'notes.md' }])
    store().setText('new-spec:r2', 'Other idea')
    store().discard('new-spec:r1')
    expect(store().texts).toEqual({ 'new-spec:r2': 'Other idea' })
    expect(store().files).toEqual({})
  })

  it('still keeps the text in memory when the browser refuses to save it', () => {
    const setItem = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => {
      throw new DOMException('Full', 'QuotaExceededError')
    })
    expect(() => store().setText('spec-refine:s1', 'EUR')).not.toThrow()
    setItem.mockRestore() // the other stores are reset after the test, and they save too
    expect(store().texts['spec-refine:s1']).toBe('EUR')
  })

  it('starts empty when the browser refuses to read', async () => {
    const getItem = vi.spyOn(Storage.prototype, 'getItem').mockImplementation(() => {
      throw new DOMException('Blocked', 'SecurityError')
    })
    await useDraftStore.persist.rehydrate()
    getItem.mockRestore()
    expect(store().texts).toEqual({})
  })
})
