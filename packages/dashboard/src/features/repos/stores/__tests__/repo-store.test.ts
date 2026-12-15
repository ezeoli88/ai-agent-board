import { describe, expect, it } from 'vitest'
import { createMockRepo } from '@/test/repo-fixture'
import { useRepoStore } from '../repo-store'

const STORAGE_KEY = 'dash-agent-repo'

const store = () => useRepoStore.getState()
const choose = (id: string) => store().setSelectedRepo(createMockRepo({ id }))

const savedIn = (storage: Storage) => JSON.parse(storage.getItem(STORAGE_KEY) ?? 'null')?.state
const chooseInAnotherTab = (selectedRepoId: string) =>
  localStorage.setItem(STORAGE_KEY, JSON.stringify({ state: { selectedRepoId }, version: 0 }))

/** Starts again from what the browser keeps: both storages. */
const reload = async () => {
  useRepoStore.setState({ selectedRepoId: null, selectedRepo: null })
  await useRepoStore.persist.rehydrate()
}
/** Same, but the browser gives a new tab an empty sessionStorage. */
const openNewTab = () => {
  sessionStorage.clear()
  return reload()
}

describe('repo store', () => {
  it('saves only the id of the chosen repo', () => {
    choose('repo-a')
    expect(savedIn(sessionStorage)).toEqual({ selectedRepoId: 'repo-a' })
    expect(savedIn(localStorage)).toEqual({ selectedRepoId: 'repo-a' })
  })

  it('starts from the saved id, without the repo itself, after a reload', async () => {
    choose('repo-a')
    await reload()
    expect(store().selectedRepoId).toBe('repo-a')
    expect(store().selectedRepo).toBeNull()
  })

  it('starts a new tab from the last choice of any tab', async () => {
    choose('repo-a')
    chooseInAnotherTab('repo-b')
    await openNewTab()
    expect(store().selectedRepoId).toBe('repo-b')
  })

  describe('with another repo chosen later in another tab', () => {
    it('keeps the repo of this tab after a reload', async () => {
      choose('repo-a')
      chooseInAnotherTab('repo-b')
      await reload()
      expect(store().selectedRepoId).toBe('repo-a')
    })

    it('keeps it too when this tab never chose: it started from the last choice then', async () => {
      chooseInAnotherTab('repo-a')
      await openNewTab()
      chooseInAnotherTab('repo-b')
      await reload()
      expect(store().selectedRepoId).toBe('repo-a')
    })

    it('does not undo that choice when this tab refreshes its repo or opens a dialog', () => {
      choose('repo-a')
      chooseInAnotherTab('repo-b')

      store().refreshSelectedRepo(createMockRepo({ id: 'repo-a', name: 'Renamed' }))
      store().openAddDialog()

      expect(store().selectedRepo?.name).toBe('Renamed')
      expect(savedIn(localStorage)).toEqual({ selectedRepoId: 'repo-b' })
    })

    it('saves the repo of this tab when the user chooses it again', () => {
      choose('repo-a')
      chooseInAnotherTab('repo-b')
      choose('repo-a')
      expect(savedIn(localStorage)).toEqual({ selectedRepoId: 'repo-a' })
    })
  })

  describe('when the repo is dropped because it no longer exists', () => {
    it('is in neither storage: not after a reload, nor in a new tab', async () => {
      choose('gone')
      store().setSelectedRepoId(null)

      await reload()
      expect(store().selectedRepoId).toBeNull()
      await openNewTab()
      expect(store().selectedRepoId).toBeNull()
    })

    it('leaves the choice of another tab for new tabs, but does not take it', async () => {
      choose('gone')
      chooseInAnotherTab('repo-b')
      store().setSelectedRepoId(null)

      await reload()
      expect(store().selectedRepoId).toBeNull()
      await openNewTab()
      expect(store().selectedRepoId).toBe('repo-b')
    })
  })

  it('ignores data of a repo that is no longer the selected one', () => {
    choose('repo-b')
    store().refreshSelectedRepo(createMockRepo({ id: 'repo-a' }))
    expect(store().selectedRepo?.id).toBe('repo-b')
  })
})
