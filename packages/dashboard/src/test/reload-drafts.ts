import { useDraftStore } from '@/stores/draft-store'

const STORAGE_KEY = 'dash-agent-drafts'

/** The unsent texts and files as a page reload leaves them: only what is in `sessionStorage`. */
export async function reloadDrafts() {
  const saved = sessionStorage.getItem(STORAGE_KEY)
  useDraftStore.setState({ texts: {}, files: {} }) // saves the empty drafts too
  if (saved === null) sessionStorage.removeItem(STORAGE_KEY)
  else sessionStorage.setItem(STORAGE_KEY, saved)
  await useDraftStore.persist.rehydrate()
}
