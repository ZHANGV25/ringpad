import { afterEach, beforeEach, vi } from 'vitest'
import { cleanup } from '@testing-library/react'
import { resetCalm } from '../lib/calm'
import { resetTicker } from '../lib/ticker'

// jsdom has no canvas; drawing code already skips a missing 2D context.
HTMLCanvasElement.prototype.getContext = (() => null) as typeof HTMLCanvasElement.prototype.getContext

// jsdom's window never has focus, so three seconds after the first frame the app would enter calm
// mode and draw four frames a second. A test that ran slowly would then see a different app from
// one that ran fast. Tests start with the window in use; the calm tests take focus away themselves.
beforeEach(() => {
  vi.spyOn(document, 'hasFocus').mockReturnValue(true)
})

afterEach(() => {
  cleanup()
  // Module state shared by every test: the frame loop and calm mode.
  resetTicker()
  resetCalm()
  document.documentElement.removeAttribute('data-theme')
  vi.useRealTimers()
  vi.restoreAllMocks()
})
