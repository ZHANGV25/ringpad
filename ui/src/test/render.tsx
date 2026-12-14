import { act, render, screen, waitFor } from '@testing-library/react'
import { App } from '../App'
import { createFakeApi, type FakeEngineApi } from '../engine/fakeApi'
import type { DeviceInfo, Settings } from '../engine/types'

interface Options {
  firstRunDone?: boolean
  settings?: Partial<Settings>
  devices?: DeviceInfo[]
}

/** A fake engine with no timers, so tests decide when anything happens. */
export function makeApi({ firstRunDone = true, settings, devices }: Options = {}): FakeEngineApi {
  return createFakeApi({ firstRunDone, startTimers: false, settings, devices })
}

/**
 * Renders the app and waits until the first snapshot has loaded and the window is listening.
 *
 * The whole start runs inside one act(): the first render, the snapshot the engine answers with,
 * the render of the main window and that window's effects (its subscriptions to file drops, meters
 * and the rest). Rendering outside act() and then waiting for the "Starting" text to go is not
 * enough: the snapshot would arrive outside act(), React would paint the window and leave its
 * effects for a later task, and a test that emits an event on its first line would now and then
 * find nobody listening.
 */
export async function renderApp(api: FakeEngineApi = makeApi()): Promise<FakeEngineApi> {
  await act(async () => {
    render(<App api={api} />)
  })
  await waitFor(() => {
    if (screen.queryByText('Starting')) throw new Error('still starting')
  })
  return api
}

/** Fills pads through the same calls the UI makes, before the app renders. */
export async function withPads(api: FakeEngineApi, slots: number[]): Promise<FakeEngineApi> {
  await api.grabClip()
  for (const slot of slots) {
    await api.saveClipToPad({ slot })
  }
  await api.stopAll()
  return api
}

export function noCableDevices(): DeviceInfo[] {
  return [
    { id: 'headphones', name: 'Headphones', direction: 'output', isDefault: true, virtualCable: null },
    { id: 'mic', name: 'Microphone', direction: 'input', isDefault: true, virtualCable: null },
  ]
}
