/** Why a canceled run of a spec card ended (`RUN_CANCELED` in the server's `spec_chain_service.rs`). */
export const RUN_CANCELED = 'Agent run canceled by user'

/** The same for a standard task (`cancel_task` in the server's `routes/tasks.rs`). */
const TASK_CANCELED = 'Task canceled by user'

/** True for the `error` event the server sends when the user cancels: it has no code that says so. */
export function isCancelMessage(message: string): boolean {
  return message === TASK_CANCELED || message === RUN_CANCELED
}

/** True for the notes of final checks the user canceled. The server may add what it found after the reason. */
export function areChecksCanceled(notes: string): boolean {
  return notes.startsWith(RUN_CANCELED)
}
