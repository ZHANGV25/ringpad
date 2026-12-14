import { expect, it, vi } from 'vitest'
import { act, cleanup, screen } from '@testing-library/react'
import { resetTicker } from '../lib/ticker'
import { makeApi, renderApp } from './render'

const RENDERS = 25
/** Twenty-five app renders take about a second, and many times that on a busy machine. */
const TIMEOUT_MS = 60_000

// Both of these went wrong about once in a hundred renders when the app's first snapshot arrived
// outside act(), so they repeat: one render says little.
it('returns with the window already listening for dropped files', async () => {
  let listening = 0
  for (let i = 0; i < RENDERS; i++) {
    const api = makeApi()
    const subscribed = vi.spyOn(api, 'onFileDrop')
    await renderApp(api)
    if (subscribed.mock.calls.length > 0) listening++
    cleanup()
  }
  expect(listening).toBe(RENDERS)
}, TIMEOUT_MS)

it('returns with the meters already following the engine', async () => {
  let following = 0
  for (let i = 0; i < RENDERS; i++) {
    const api = await renderApp()
    const fill = screen.getByRole('meter', { name: 'What your team hears' }).querySelector('.level-fill') as HTMLElement
    vi.useFakeTimers({ toFake: ['requestAnimationFrame', 'cancelAnimationFrame', 'performance', 'setTimeout', 'clearTimeout'] })
    // Forget the frame the render asked for under real timers.
    resetTicker()
    act(() => api.simulateMeters({ source: 0, mic: 0, outgoing: 1 }))
    act(() => vi.advanceTimersByTime(16))
    if (fill.style.transform === 'scaleX(1.0000)') following++
    vi.useRealTimers()
    resetTicker()
    cleanup()
  }
  expect(following).toBe(RENDERS)
}, TIMEOUT_MS)
