import { describe, expect, it, vi } from 'vitest'
import { act, fireEvent, screen, waitFor, within } from '@testing-library/react'
import { makeApi, renderApp, withPads } from '../../test/render'
import { MODE_HINTS } from './PadSheet'

function slotClass(slot: number): string {
  return document.querySelector(`[data-slot="${slot}"]`)?.className ?? ''
}

function openSheet(pad: number): HTMLElement {
  fireEvent.click(screen.getByRole('button', { name: `Pad ${pad} options` }))
  return screen.getByRole('dialog', { name: `Pad ${pad}` })
}

describe('play mode in the pad sheet', () => {
  it('starts on Restart, which is how pads have always played, and says what it does', async () => {
    await renderApp(await withPads(makeApi(), [0]))
    const sheet = openSheet(1)
    const modes = within(sheet).getByRole('tablist', { name: 'Play mode' })
    expect(within(modes).getAllByRole('tab').map((tab) => tab.textContent)).toEqual(['Restart', 'Overlap', 'Stop', 'Loop'])
    expect(within(modes).getByRole('tab', { name: 'Restart' }).getAttribute('aria-selected')).toBe('true')
    expect(within(sheet).getByText('Plays alone and cuts other sounds. Press again to start over.')).toBeTruthy()
  })

  it('sets each mode and explains it in a sentence', async () => {
    const api = await renderApp(await withPads(makeApi(), [0]))
    const setMode = vi.spyOn(api, 'setPadMode')
    const sheet = openSheet(1)
    for (const [label, mode] of [['Overlap', 'overlap'], ['Stop', 'stop'], ['Loop', 'loop'], ['Restart', 'restart']] as const) {
      fireEvent.click(within(sheet).getByRole('tab', { name: label }))
      expect(setMode).toHaveBeenLastCalledWith({ slot: 0, mode })
      await waitFor(() => expect(within(sheet).getByRole('tab', { name: label }).getAttribute('aria-selected')).toBe('true'))
      expect(within(sheet).getByRole('status').textContent).toBe(MODE_HINTS[mode])
    }
    expect((await api.getSnapshot()).pads.pads[0]?.mode).toBe('restart')
  })

  it('moves between modes with the arrow keys', async () => {
    const api = await renderApp(await withPads(makeApi(), [0]))
    const sheet = openSheet(1)
    fireEvent.keyDown(within(sheet).getByRole('tablist', { name: 'Play mode' }), { key: 'ArrowRight' })
    await waitFor(async () => expect((await api.getSnapshot()).pads.pads[0]?.mode).toBe('overlap'))
  })
})

describe('volume while the pad plays', () => {
  it.each(['restart', 'overlap', 'stop', 'loop'] as const)('sends every move of the slider and leaves a %s pad playing', async (mode) => {
    const api = await renderApp(await withPads(makeApi(), [0]))
    await act(() => api.setPadMode({ slot: 0, mode }))
    const setVolume = vi.spyOn(api, 'setPadVolume')
    fireEvent.click(screen.getByRole('button', { name: 'Play Pad 1' }))
    await waitFor(() => expect(slotClass(0)).toContain('playing'))
    const slider = within(openSheet(1)).getByRole('slider', { name: 'Volume' })
    for (const volume of [0.6, 0.4, 0.2]) {
      fireEvent.change(slider, { target: { value: String(volume) } })
      expect(setVolume).toHaveBeenLastCalledWith({ slot: 0, volume })
      await waitFor(() => expect((slider as HTMLInputElement).value).toBe(String(volume)))
    }
    expect(setVolume).toHaveBeenCalledTimes(3)
    expect(slotClass(0)).toContain('playing')
    api.dispose()
  })
})

describe('pads on the main window', () => {
  it('marks a pad that does not simply restart', async () => {
    const api = await renderApp(await withPads(makeApi(), [0, 1, 2, 3]))
    expect(document.querySelectorAll('.pad-mode')).toHaveLength(0)
    await act(() => api.setPadMode({ slot: 1, mode: 'overlap' }))
    await act(() => api.setPadMode({ slot: 2, mode: 'stop' }))
    await act(() => api.setPadMode({ slot: 3, mode: 'loop' }))
    const marks = [0, 1, 2, 3].map((slot) => document.querySelector(`[data-slot="${slot}"] .pad-mode`)?.textContent ?? null)
    expect(marks).toEqual([null, 'Overlap', 'Stop', 'Loop'])
  })

  it('shows two overlapping pads playing at once', async () => {
    const api = await renderApp(await withPads(makeApi(), [0, 1]))
    await act(() => api.setPadMode({ slot: 0, mode: 'overlap' }))
    await act(() => api.setPadMode({ slot: 1, mode: 'overlap' }))
    fireEvent.click(screen.getByRole('button', { name: 'Play Pad 1' }))
    fireEvent.click(screen.getByRole('button', { name: 'Play Pad 2' }))
    await waitFor(() => {
      expect(slotClass(0)).toContain('playing')
      expect(slotClass(1)).toContain('playing')
    })
    // Pads going out are not the clip going out.
    expect(screen.getByRole('region', { name: 'Current clip' }).className).not.toContain('on-air')
  })

  it('offers to stop a looping pad while it plays, and stops it', async () => {
    const api = await renderApp(await withPads(makeApi(), [0]))
    await act(() => api.setPadMode({ slot: 0, mode: 'loop' }))
    fireEvent.click(screen.getByRole('button', { name: 'Play Pad 1' }))
    const stop = await screen.findByRole('button', { name: 'Stop Pad 1' })
    expect(slotClass(0)).toContain('playing')
    fireEvent.click(stop)
    expect(await screen.findByRole('button', { name: 'Play Pad 1' })).toBeTruthy()
    expect(slotClass(0)).not.toContain('playing')
    api.dispose()
  })

  it('lets a pad that plays alone cut the overlapping ones', async () => {
    const api = await renderApp(await withPads(makeApi(), [0, 1]))
    await act(() => api.setPadMode({ slot: 0, mode: 'loop' }))
    fireEvent.click(screen.getByRole('button', { name: 'Play Pad 1' }))
    await waitFor(() => expect(slotClass(0)).toContain('playing'))
    fireEvent.click(screen.getByRole('button', { name: 'Play Pad 2' }))
    await waitFor(() => expect(slotClass(1)).toContain('playing'))
    expect(slotClass(0)).not.toContain('playing')
    api.dispose()
  })
})