import { describe, expect, it, vi } from 'vitest'
import { act, fireEvent, screen, waitFor, within } from '@testing-library/react'
import { makeApi, renderApp, withPads } from '../../test/render'
import type { FakeEngineApi } from '../../engine/fakeApi'
import type { Settings } from '../../engine/types'

const LABEL = /Mute my mic while this pad plays/

function openSheet(pad: number): HTMLElement {
  fireEvent.click(screen.getByRole('button', { name: `Pad ${pad} options` }))
  return screen.getByRole('dialog', { name: `Pad ${pad}` })
}

/** The app with two looping pads: pad 1 mutes the mic, pad 2 does not. */
async function twoLoops(settings?: Partial<Settings>): Promise<FakeEngineApi> {
  const api = await withPads(makeApi({ settings }), [0, 1])
  await api.setPadMode({ slot: 0, mode: 'loop' })
  await api.setPadMode({ slot: 1, mode: 'loop' })
  await api.setPadMuteMic({ slot: 0, muteMic: true })
  return renderApp(api)
}

describe('the mic switch in the pad sheet', () => {
  it('is off until it is turned on, for that pad only', async () => {
    const api = await renderApp(await withPads(makeApi(), [0, 1]))
    const setMute = vi.spyOn(api, 'setPadMuteMic')
    const toggle = within(openSheet(1)).getByRole<HTMLInputElement>('switch', { name: LABEL })
    expect(toggle.checked).toBe(false)
    fireEvent.click(toggle)
    expect(setMute).toHaveBeenLastCalledWith({ slot: 0, muteMic: true })
    await waitFor(() => expect(toggle.checked).toBe(true))
    expect((await api.getSnapshot()).pads.pads.slice(0, 2).map((pad) => pad?.muteMic)).toEqual([true, false])
    fireEvent.click(toggle)
    expect(setMute).toHaveBeenLastCalledWith({ slot: 0, muteMic: false })
    await waitFor(() => expect(toggle.checked).toBe(false))
  })

  it('says when the mic comes back', async () => {
    await renderApp(await withPads(makeApi(), [0]))
    expect(within(openSheet(1)).getByText('Your mic comes back when the sound stops.')).toBeTruthy()
  })
})

describe('the footer while a pad mutes the mic', () => {
  it('says the mic is muted only while that pad sounds', async () => {
    const api = await twoLoops()
    expect(screen.queryByText('Mic muted')).toBeNull()
    await act(() => api.playPad({ slot: 1 }))
    expect(screen.queryByText('Mic muted')).toBeNull()
    await act(() => api.playPad({ slot: 0 }))
    expect(screen.getByText('Mic muted')).toBeTruthy()
    await act(() => api.playPad({ slot: 0 }))
    expect(screen.queryByText('Mic muted')).toBeNull()
    api.dispose()
  })

  it('goes away on Stop and when the switch is turned off', async () => {
    const api = await twoLoops()
    await act(() => api.playPad({ slot: 0 }))
    expect(screen.getByText('Mic muted')).toBeTruthy()
    await act(() => api.stopAll())
    expect(screen.queryByText('Mic muted')).toBeNull()
    await act(() => api.playPad({ slot: 0 }))
    await act(() => api.setPadMuteMic({ slot: 0, muteMic: false }))
    expect(screen.queryByText('Mic muted')).toBeNull()
    api.dispose()
  })

  it('says Mic off, not muted, when the person turned it off', async () => {
    const api = await twoLoops({ micMode: 'toggle', hotkeys: { grab: null, send: null, sendAlt: null, stop: null, save: null, talk: 'v' } })
    await act(() => api.playPad({ slot: 0 }))
    expect(screen.getByText('Mic off')).toBeTruthy()
    await act(async () => api.simulateKey('v'))
    expect(screen.getByText('Mic muted')).toBeTruthy()
    await act(() => api.playPad({ slot: 0 }))
    expect(screen.getByText('Mic on')).toBeTruthy()
    api.dispose()
  })

  it('says nothing when Ringpad does not send the mic at all', async () => {
    const api = await twoLoops({ micEnabled: false })
    await act(() => api.playPad({ slot: 0 }))
    expect(screen.queryByText('Mic muted')).toBeNull()
    api.dispose()
  })
})

describe('the fake engine', () => {
  it('keeps the setting when a new sound is dropped on the pad, and refuses empty pads', async () => {
    const api = await withPads(makeApi(), [0])
    await api.setPadMuteMic({ slot: 0, muteMic: true })
    expect((await api.importPad({ slot: 0, path: 'C:/Sounds/horn.mp3' })).muteMic).toBe(true)
    await expect(api.setPadMuteMic({ slot: 6, muteMic: true })).rejects.toThrow()
    api.dispose()
  })
})
