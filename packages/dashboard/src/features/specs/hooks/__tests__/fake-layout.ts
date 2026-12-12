import { fireEvent } from '@/test/test-utils'

/** Gives an element the size that jsdom, which has no layout, cannot. */
export function setSize(element: HTMLElement, scrollHeight: number, clientHeight: number) {
  Object.defineProperty(element, 'scrollHeight', { configurable: true, get: () => scrollHeight })
  Object.defineProperty(element, 'clientHeight', { configurable: true, get: () => clientHeight })
}

/** Runs the ResizeObserver callbacks, which the browser does after a layout. */
export function reportSize() {
  const { instances } = ResizeObserver as unknown as { instances: { simulateResize: () => void }[] }
  instances.forEach((observer) => observer.simulateResize())
}

/** A layout that does not move the scroll. */
export function layOut(element: HTMLElement, scrollHeight: number, clientHeight: number) {
  setSize(element, scrollHeight, clientHeight)
  reportSize()
}

/** Its tab goes to the back: no size, and no scroll position. */
export function hide(element: HTMLElement) {
  element.scrollTop = 0
  layOut(element, 0, 0)
}

/** A scroll with its event: by the user, or by the browser when a layout moves the scroll. */
export function scrollTo(element: HTMLElement, top: number) {
  element.scrollTop = top
  fireEvent.scroll(element)
}
