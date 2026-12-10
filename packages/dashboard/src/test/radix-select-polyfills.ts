/**
 * jsdom lacks a few DOM APIs that Radix Select calls when it opens via pointer
 * events. Call `installRadixSelectPolyfills()` in a `beforeAll` of test files
 * that interact with <Select> (open it and pick options).
 *
 * Only missing APIs are added, so this is a no-op in real browsers or if a
 * future jsdom implements them.
 */
export function installRadixSelectPolyfills(): void {
  // Typed as optional so the existence checks below are meaningful to TS
  const elementProto: Partial<
    Pick<Element, 'hasPointerCapture' | 'releasePointerCapture' | 'scrollIntoView'>
  > = window.HTMLElement.prototype

  if (!elementProto.hasPointerCapture) {
    elementProto.hasPointerCapture = () => false
  }
  if (!elementProto.releasePointerCapture) {
    elementProto.releasePointerCapture = () => {}
  }
  if (!elementProto.scrollIntoView) {
    elementProto.scrollIntoView = () => {}
  }

  if (typeof window.ResizeObserver === 'undefined') {
    class ResizeObserverStub implements ResizeObserver {
      observe(): void {}
      unobserve(): void {}
      disconnect(): void {}
    }
    window.ResizeObserver = ResizeObserverStub
    globalThis.ResizeObserver = ResizeObserverStub
  }
}
