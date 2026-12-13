import { useEffect, useRef, type RefObject } from 'react'

const CONTROLS = 'a[href], button, input, select, textarea, summary, [tabindex]'

function tabStops(root: Element): HTMLElement[] {
  return Array.from(root.querySelectorAll<HTMLElement>(CONTROLS)).filter((element) => element.tabIndex >= 0 && !element.matches(':disabled'))
}

/**
 * Keeps keyboard focus in a panel that covers the window: it moves to the first control when the
 * panel opens, stays inside while it is open, and goes back to where it came from afterwards.
 * Give the returned ref to the panel, and make the panel focusable (tabIndex -1).
 */
export function useModalFocus<T extends HTMLElement>(): RefObject<T | null> {
  const ref = useRef<T>(null)
  useEffect(() => {
    const panel = ref.current
    if (!panel) return undefined
    const opener = document.activeElement
    const openerHome = opener?.parentElement
    // The panel may still be sliding in, so don't let the browser scroll to meet it.
    const enter = () => (tabStops(panel)[0] ?? panel).focus({ preventScroll: true })
    enter()

    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Tab') return
      const stops = tabStops(panel)
      const from = event.shiftKey ? stops[0] : stops.at(-1)
      const atEdge = document.activeElement === panel || document.activeElement === from
      if (from && !atEdge) return
      event.preventDefault()
      const to = event.shiftKey ? stops.at(-1) : stops[0]
      ;(to ?? panel).focus()
    }
    // Covers the rest, such as Tab after the focused button was replaced by another.
    const onFocusIn = (event: FocusEvent) => {
      if (event.target instanceof Node && !panel.contains(event.target)) enter()
    }
    window.addEventListener('keydown', onKeyDown)
    document.addEventListener('focusin', onFocusIn)
    return () => {
      window.removeEventListener('keydown', onKeyDown)
      document.removeEventListener('focusin', onFocusIn)
      // Clearing a pad removes its options button; the pad itself is the next best place.
      const back = opener?.isConnected ? opener : openerHome && tabStops(openerHome)[0]
      if (back instanceof HTMLElement) back.focus()
    }
  }, [])
  return ref
}
