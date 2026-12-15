/**
 * `onInteractOutside` for the content of a modal: runs the caller's own handler, and keeps the
 * modal open when the interaction was with a toast. Toasts are outside every modal, but clicking
 * one is not leaving it.
 */
export function ignoreToasts<E extends Event>(onInteractOutside?: (event: E) => void) {
  return (event: E) => {
    onInteractOutside?.(event)
    if (event.target instanceof Element && event.target.closest('[data-sonner-toaster]')) {
      event.preventDefault()
    }
  }
}
