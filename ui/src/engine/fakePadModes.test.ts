import { afterEach, describe, expect, it, vi } from 'vitest'
import { createFakeApi, type FakeEngineApi } from './fakeApi'
import type { Playback } from './types'

afterEach(() => vi.useRealTimers())

async function board(): Promise<FakeEngineApi> {
  const api = createFakeApi({ startTimers: false })
  await api.grabClip()
  for (const slot of [0, 1, 2]) await api.saveClipToPad({ slot })
  await api.stopAll()
  return api
}

async function playing(api: FakeEngineApi): Promise<number[]> {
  const { padsPlaying = [] } = (await api.getSnapshot()).playback
  return padsPlaying.flatMap((on, slot) => (on ? [slot] : []))
}

describe('fake engine play modes', () => {
  it('gives every pad the restart mode, one sound at a time', async () => {
    const api = await board()
    expect((await api.getSnapshot()).pads.pads.slice(0, 3).map((pad) => pad?.mode)).toEqual(['restart', 'restart', 'restart'])
    await api.playPad({ slot: 0 })
    await api.playPad({ slot: 1 })
    expect(await playing(api)).toEqual([1])
    expect((await api.getSnapshot()).playback).toMatchObject({ sending: true, pad: 1 })
    api.dispose()
  })

  it('plays overlap pads together and ends each after its length', async () => {
    vi.useFakeTimers()
    const api = await board()
    const seen: Playback[] = []
    api.onPlayback((playback) => seen.push(playback))
    await api.setPadMode({ slot: 0, mode: 'overlap' })
    await api.setPadMode({ slot: 1, mode: 'overlap' })
    await api.playPad({ slot: 0 })
    await api.playPad({ slot: 1 })
    expect(await playing(api)).toEqual([0, 1])
    expect(seen.at(-1)).toMatchObject({ sending: true, pad: 0 })
    vi.advanceTimersByTime(60_000)
    expect(await playing(api)).toEqual([])
    expect(seen.at(-1)).toMatchObject({ sending: false, pad: null })
    api.dispose()
  })

  it('keeps the clip on air while a pad overlaps it', async () => {
    const api = await board()
    await api.setPadMode({ slot: 2, mode: 'overlap' })
    await api.sendClip()
    await api.playPad({ slot: 2 })
    // `pad` stays empty while the clip itself is going out.
    expect((await api.getSnapshot()).playback).toMatchObject({ sending: true, pad: null })
    expect(await playing(api)).toEqual([2])
    api.dispose()
  })

  it('stops a stop pad on the second press and a loop only when pressed again', async () => {
    vi.useFakeTimers()
    const api = await board()
    await api.setPadMode({ slot: 0, mode: 'stop' })
    await api.setPadMode({ slot: 1, mode: 'loop' })
    await api.playPad({ slot: 0 })
    await api.playPad({ slot: 1 })
    expect(await playing(api)).toEqual([0, 1])
    await api.playPad({ slot: 0 })
    expect(await playing(api)).toEqual([1])
    vi.advanceTimersByTime(600_000)
    expect(await playing(api)).toEqual([1])
    await api.playPad({ slot: 1 })
    expect(await playing(api)).toEqual([])
    api.dispose()
  })

  it('stops loops on Stop, on a pad that plays alone, on clearing and on a mode change', async () => {
    const api = await board()
    await api.setPadMode({ slot: 0, mode: 'loop' })

    await api.playPad({ slot: 0 })
    await api.stopAll()
    expect(await playing(api)).toEqual([])

    await api.playPad({ slot: 0 })
    await api.playPad({ slot: 1 })
    expect(await playing(api)).toEqual([1])
    await api.stopAll()

    await api.playPad({ slot: 0 })
    await api.setPadMode({ slot: 0, mode: 'overlap' })
    expect(await playing(api)).toEqual([])

    await api.setPadMode({ slot: 0, mode: 'loop' })
    await api.playPad({ slot: 0 })
    await api.clearPad({ slot: 0 })
    expect(await playing(api)).toEqual([])
    api.dispose()
  })

  it('stops a pad that plays alone on clearing and on a mode change, and only that pad', async () => {
    vi.useFakeTimers()
    const api = await board()
    const seen: Playback[] = []
    api.onPlayback((playback) => seen.push(playback))

    await api.playPad({ slot: 0 })
    await api.setPadMode({ slot: 1, mode: 'loop' })
    await api.clearPad({ slot: 1 })
    expect(await playing(api)).toEqual([0])
    await api.setPadMode({ slot: 0, mode: 'overlap' })
    expect(await playing(api)).toEqual([])
    expect(seen.at(-1)).toMatchObject({ sending: false, pad: null })

    await api.playPad({ slot: 2 })
    await api.clearPad({ slot: 2 })
    expect(await playing(api)).toEqual([])
    expect(seen.at(-1)).toMatchObject({ sending: false, pad: null })

    // The clip plays on: it is on the send player, but it is not the pad.
    await api.sendClip()
    await api.clearPad({ slot: 0 })
    expect((await api.getSnapshot()).playback).toMatchObject({ sending: true, pad: null })
    api.dispose()
  })

  it('keeps a typed name and the pad’s settings under a new sound', async () => {
    const api = await board()
    await api.renamePad({ slot: 1, name: 'Airhorn' })
    await api.setPadVolume({ slot: 1, volume: 0.3 })
    await api.setPadHotkey({ slot: 1, hotkey: 'f5' })
    await api.setPadMode({ slot: 1, mode: 'loop' })
    await api.setPadMuteMic({ slot: 1, muteMic: true })
    const kept = { slot: 1, name: 'Airhorn', volume: 0.3, hotkey: 'f5', mode: 'loop', muteMic: true }

    await api.updateSettings({ patch: { grabSeconds: 9 } })
    await api.grabClip()
    expect(await api.saveClipToPad({ slot: 1 })).toMatchObject({ ...kept, seconds: 9 })
    expect((await api.getSnapshot()).pads.pads[1]).toMatchObject({ ...kept, seconds: 9 })
    expect(await api.importPad({ slot: 1, path: 'C:/Sounds/horn.mp3' })).toMatchObject({ ...kept, seconds: 2.8 })

    // A cleared pad starts fresh.
    await api.clearPad({ slot: 1 })
    expect(await api.saveClipToPad({ slot: 1 })).toMatchObject({ name: 'Pad 2', hotkey: 'f2', mode: 'restart', muteMic: false })
    expect((await api.importPad({ slot: 1, path: 'C:/Sounds/horn.mp3' })).name).toBe('horn')
    api.dispose()
  })

  it('replaces a name nobody typed', async () => {
    const api = await board()
    const horn = { slot: 1, path: 'C:/Sounds/horn.mp3' }
    expect((await api.importPad(horn)).name).toBe('horn')
    expect((await api.saveClipToPad({ slot: 1 })).name).toBe('Pad 2')
    // Typed, and then taken back: emptied, or the automatic name typed out.
    for (const name of ['  ', 'Pad 2']) {
      await api.renamePad({ slot: 1, name: 'Airhorn' })
      await api.renamePad({ slot: 1, name })
      expect((await api.importPad(horn)).name).toBe('horn')
    }
    api.dispose()
  })

  it('keeps a pad mode when a new sound is dropped on the pad, and refuses empty pads', async () => {
    const api = await board()
    await api.setPadMode({ slot: 1, mode: 'loop' })
    expect((await api.importPad({ slot: 1, path: 'C:/Sounds/horn.mp3' })).mode).toBe('loop')
    await expect(api.setPadMode({ slot: 6, mode: 'loop' })).rejects.toThrow()
    api.dispose()
  })
})