import { vi } from 'vitest'

/**
 * Runs the exit animations of the browser, which jsdom has not: the sheet's `animate-out` classes
 * (tw-animate-css) give an element that is closing an animation. Radix's Presence keeps such an
 * element mounted until the animation ends, and a closing modal keeps `pointer-events: none` on the
 * page meanwhile. Here no animation ends, so a closing element stays.
 */
export function animateExits() {
  const real = window.getComputedStyle.bind(window)
  vi.spyOn(window, 'getComputedStyle').mockImplementation((element, pseudo) => {
    const style = real(element, pseudo)
    if (!element.hasAttribute('data-state')) return style
    return new Proxy(style, {
      get(target, prop) {
        if (prop === 'animationName') return element.getAttribute('data-state') === 'closed' ? 'exit' : 'enter'
        const value = Reflect.get(target, prop, target)
        return typeof value === 'function' ? value.bind(target) : value
      },
    })
  })
}
