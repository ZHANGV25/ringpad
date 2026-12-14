import { beforeEach, describe, expect, it, vi } from 'vitest'
import { DEFAULT_SETTINGS, type SettingsPatch } from './types'

type Callback = (event: { payload: unknown }) => void

const tauri = vi.hoisted(() => ({
  invoke: vi.fn(async (..._args: unknown[]) => 'ok' as unknown),
  listeners: new Map<string, (event: { payload: unknown }) => void>(),
  unlisten: vi.fn(),
  dragHandler: null as null | ((event: { payload: unknown }) => void),
}))

vi.mock('@tauri-apps/api/core', () => ({ invoke: tauri.invoke }))
vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(async (name: string, callback: Callback) => {
    tauri.listeners.set(name, callback)
    return tauri.unlisten
  }),
}))
vi.mock('@tauri-apps/api/webview', () => ({
  getCurrentWebview: () => ({
    onDragDropEvent: async (callback: Callback) => {
      tauri.dragHandler = callback
      return tauri.unlisten
    },
  }),
}))

const { tauriApi } = await import('./tauriApi')
const { selectEngineApi } = await import('./select')
const { normalizeAsyncUnlisten } = await import('./api')

async function flush(): Promise<void> {
  await new Promise((resolve) => setTimeout(resolve, 0))
}

beforeEach(() => {
  tauri.invoke.mockClear()
  tauri.invoke.mockImplementation(async () => 'ok')
  tauri.unlisten.mockClear()
  tauri.listeners.clear()
})

describe('tauri api', () => {
  it('maps every command to its IPC name and arguments', async () => {
    const calls: Array<[() => Promise<unknown>, string, unknown?]> = [
      [() => tauriApi.getSnapshot(), 'get_snapshot'],
      [() => tauriApi.listDevices(), 'list_devices'],
      [() => tauriApi.listAudioApps(), 'list_audio_apps'],
      [() => tauriApi.updateSettings({ patch: { grabSeconds: 3 } }), 'update_settings', { patch: { grabSeconds: 3 } }],
      [() => tauriApi.grabClip(), 'grab_clip'],
      [() => tauriApi.previewClip(), 'preview_clip'],
      [() => tauriApi.sendClip(), 'send_clip'],
      [() => tauriApi.stopAll(), 'stop_all'],
      [() => tauriApi.saveClipToPad({ slot: 1 }), 'save_clip_to_pad', { slot: 1 }],
      [() => tauriApi.playPad({ slot: 2 }), 'play_pad', { slot: 2 }],
      [() => tauriApi.importPad({ slot: 0, path: 'a.wav' }), 'import_pad', { slot: 0, path: 'a.wav' }],
      [() => tauriApi.pickSoundFile(), 'pick_sound_file'],
      [() => tauriApi.renamePad({ slot: 0, name: 'A' }), 'rename_pad', { slot: 0, name: 'A' }],
      [() => tauriApi.setPadVolume({ slot: 0, volume: 0.5 }), 'set_pad_volume', { slot: 0, volume: 0.5 }],
      [() => tauriApi.setPadHotkey({ slot: 0, hotkey: null }), 'set_pad_hotkey', { slot: 0, hotkey: null }],
      [() => tauriApi.setPadMode({ slot: 3, mode: 'loop' }), 'set_pad_mode', { slot: 3, mode: 'loop' }],
      [() => tauriApi.setPadMuteMic({ slot: 3, muteMic: true }), 'set_pad_mute_mic', { slot: 3, muteMic: true }],
      [() => tauriApi.clearPad({ slot: 0 }), 'clear_pad', { slot: 0 }],
      [() => tauriApi.beginKeyCapture(), 'begin_key_capture'],
      [() => tauriApi.cancelKeyCapture(), 'cancel_key_capture'],
      [() => tauriApi.playTestTone(), 'play_test_tone'],
      [() => tauriApi.openExternal({ url: 'https://x.dev' }), 'open_external', { url: 'https://x.dev' }],
      [() => tauriApi.openClipsFolder(), 'open_clips_folder'],
      [() => tauriApi.testTalkKeys(), 'test_talk_keys'],
      [() => tauriApi.installVirtualMic(), 'install_virtual_mic'],
      [() => tauriApi.micUsers(), 'mic_users'],
    ]
    for (const [run, name, args] of calls) {
      await run()
      expect(tauri.invoke).toHaveBeenLastCalledWith(name, args)
    }
    expect(tauri.invoke).toHaveBeenCalledTimes(calls.length)
  })

  it('subscribes to every event and passes the payload', async () => {
    const handler = vi.fn()
    const subscriptions = {
      status: tauriApi.onStatus,
      meters: tauriApi.onMeters,
      live: tauriApi.onLive,
      clip: tauriApi.onClip,
      pads: tauriApi.onPads,
      playback: tauriApi.onPlayback,
      devices: tauriApi.onDevices,
      settings: tauriApi.onSettings,
      'key-captured': tauriApi.onKeyCaptured,
      error: tauriApi.onError,
      talk: tauriApi.onTalk,
    }
    const offs = Object.values(subscriptions).map((subscribe) => subscribe(handler))
    await flush()
    for (const name of Object.keys(subscriptions)) {
      tauri.listeners.get(name)?.({ payload: name })
      expect(handler).toHaveBeenLastCalledWith(name)
    }
    offs.forEach((off) => off())
    expect(tauri.unlisten).toHaveBeenCalledTimes(offs.length)
  })

  it('turns webview drag events into file drop events', async () => {
    const handler = vi.fn()
    const off = tauriApi.onFileDrop(handler)
    await flush()
    const position = { x: 4, y: 8 }
    const send = (payload: unknown) => tauri.dragHandler?.({ payload })
    send({ type: 'enter', paths: ['a.wav'], position })
    send({ type: 'over', position })
    send({ type: 'drop', paths: ['a.wav'], position })
    send({ type: 'leave' })
    send({ type: 'unknown' })
    expect(handler.mock.calls.map(([event]) => event)).toEqual([
      { type: 'enter', paths: ['a.wav'], position },
      { type: 'over', position },
      { type: 'drop', paths: ['a.wav'], position },
      { type: 'leave' },
      { type: 'leave' },
    ])
    off()
    expect(tauri.unlisten).toHaveBeenCalledOnce()
  })
})

describe('normalizeAsyncUnlisten', () => {
  it('unlistens once the listener resolves, even if unsubscribed first', async () => {
    const unlisten = vi.fn()
    const off = normalizeAsyncUnlisten(Promise.resolve(unlisten))
    off()
    await flush()
    expect(unlisten).toHaveBeenCalledOnce()
  })

  it('ignores a listener that failed to register', async () => {
    const off = normalizeAsyncUnlisten(Promise.reject(new Error('no ipc')))
    await flush()
    expect(() => off()).not.toThrow()
  })
})

describe('selectEngineApi', () => {
  it('uses Tauri inside the app and the fake in a browser', () => {
    window.__TAURI_INTERNALS__ = {}
    expect(selectEngineApi()).toBe(tauriApi)
    delete window.__TAURI_INTERNALS__
    const fake = selectEngineApi()
    expect(fake).not.toBe(tauriApi)
    fake.dispose?.()
  })
})

/**
 * The real backend runs commands side by side. Here the first save is slow, so a call sent while it
 * runs is saved before it. `saved` is what reached the disk, in order.
 */
function slowFirstSave(): { saved: unknown[]; finishFirst: () => void } {
  const saved: unknown[] = []
  let finishFirst = (): void => undefined
  const first = new Promise<void>((resolve) => {
    finishFirst = resolve
  })
  let calls = 0
  tauri.invoke.mockImplementation(async (_name: unknown, args: unknown) => {
    calls += 1
    if (calls === 1) await first
    saved.push(args)
    return args
  })
  return { saved, finishFirst }
}

describe('a slider dragged faster than the disk', () => {
  it('never saves an older pad volume over a newer one', async () => {
    const { saved, finishFirst } = slowFirstSave()
    const drag = [0.9, 0.8, 0.7, 0.6, 0.5, 0.4].map((volume) => tauriApi.setPadVolume({ slot: 0, volume }))
    await flush()
    finishFirst()
    const results = await Promise.all(drag)
    expect(saved.at(-1)).toEqual({ slot: 0, volume: 0.4 })
    // The values in between were never heard, so they are not saved either.
    expect(saved).toEqual([{ slot: 0, volume: 0.9 }, { slot: 0, volume: 0.4 }])
    expect(results.at(-1)).toEqual({ slot: 0, volume: 0.4 })
  })

  it('sends a value at once when nothing is being saved', async () => {
    void tauriApi.setPadVolume({ slot: 0, volume: 0.9 })
    expect(tauri.invoke).toHaveBeenCalledWith('set_pad_volume', { slot: 0, volume: 0.9 })
    await flush()
    void tauriApi.setPadVolume({ slot: 0, volume: 0.3 })
    expect(tauri.invoke).toHaveBeenLastCalledWith('set_pad_volume', { slot: 0, volume: 0.3 })
  })

  it('keeps the last value of every pad', async () => {
    const { saved, finishFirst } = slowFirstSave()
    const drag = [
      tauriApi.setPadVolume({ slot: 0, volume: 0.9 }),
      tauriApi.setPadVolume({ slot: 0, volume: 0.8 }),
      tauriApi.setPadVolume({ slot: 1, volume: 0.7 }),
      tauriApi.setPadVolume({ slot: 1, volume: 0.6 }),
    ]
    await flush()
    finishFirst()
    await Promise.all(drag)
    expect(saved).toEqual([{ slot: 0, volume: 0.9 }, { slot: 0, volume: 0.8 }, { slot: 1, volume: 0.6 }])
  })

  it('never saves an older setting over a newer one, and drops no other setting', async () => {
    const { saved, finishFirst } = slowFirstSave()
    const patches: SettingsPatch[] = [
      { sendVolume: 0.9 },
      { sendVolume: 0.8 },
      { sendVolume: 0.2 },
      { hotkeys: { ...DEFAULT_SETTINGS.hotkeys, grab: 'f11' } },
      { hotkeys: { ...DEFAULT_SETTINGS.hotkeys, grab: 'f11', send: 'f12' } },
      { ducking: true },
      { ducking: false },
      { sendVolume: 0.3 },
      { monitorVolume: 0.5 },
    ]
    const sent = patches.map((patch) => tauriApi.updateSettings({ patch }))
    await flush()
    finishFirst()
    await Promise.all(sent)
    // Only a slider's own next value replaces one that waits.
    expect(saved).toEqual(patches.filter((patch) => patch.sendVolume !== 0.8).map((patch) => ({ patch })))
  })

  it('goes on after a save that failed', async () => {
    tauri.invoke.mockImplementationOnce(async () => {
      throw new Error('disk full')
    })
    const failed = tauriApi.setPadVolume({ slot: 0, volume: 0.9 })
    const next = tauriApi.setPadVolume({ slot: 0, volume: 0.1 })
    await expect(failed).rejects.toThrow('disk full')
    await expect(next).resolves.toBe('ok')
    expect(tauri.invoke).toHaveBeenLastCalledWith('set_pad_volume', { slot: 0, volume: 0.1 })
  })

  it('tells the caller of a skipped value when the save that replaced it fails', async () => {
    const first = tauriApi.setPadVolume({ slot: 0, volume: 0.9 })
    const skipped = tauriApi.setPadVolume({ slot: 0, volume: 0.5 })
    const newest = tauriApi.setPadVolume({ slot: 0, volume: 0.1 })
    tauri.invoke.mockImplementationOnce(async () => {
      throw new Error('disk full')
    })
    const outcomes = await Promise.allSettled([first, skipped, newest])
    expect(outcomes.map((outcome) => outcome.status)).toEqual(['fulfilled', 'rejected', 'rejected'])
    expect(tauri.invoke).toHaveBeenCalledTimes(2)
  })
})
