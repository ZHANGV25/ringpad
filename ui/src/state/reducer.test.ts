import { describe, expect, it } from 'vitest'
import { DEFAULT_SETTINGS, makeEmptyPads, type PadInfo, type Snapshot } from '../engine/types'
import { engineReducer, initialEngineState, type EngineAction, type EngineState } from './reducer'

const pad: PadInfo = { slot: 0, name: 'Horn', seconds: 1, volume: 0.8, hotkey: 'f1', mode: 'restart', muteMic: false, peaks: [] }

function sampleSnapshot(): Snapshot {
  return {
    page: 1,
    version: '1',
    backend: 'test',
    status: { number: 1, kind: 'running', sourceLabel: 'Discord' },
    settings: { ...DEFAULT_SETTINGS, firstRunDone: true, number: 2 },
    devices: { number: 7, devices: [] },
    clip: { number: 6, clip: null },
    pads: { number: 3, pads: makeEmptyPads() },
    playback: { number: 4, sending: false, previewing: false, saveArmed: false },
    virtualCaptureHint: null,
    talk: { number: 5, micOpen: true, holding: [], blocked: null },
  }
}

describe('engineReducer', () => {
  it('loads a snapshot without mutating the previous state', () => {
    const previous = initialEngineState
    const snapshot = sampleSnapshot()
    const next = engineReducer(previous, { type: 'snapshot', snapshot })
    expect(previous.loaded).toBe(false)
    expect(next.loaded).toBe(true)
    expect(next.status).toEqual({ number: 1, kind: 'running', sourceLabel: 'Discord' })
  })

  it('never lets an older status replace a newer one', () => {
    const shown = (number: number) => ({ number, kind: 'stopped' as const, reason: String(number) })
    const show = (numbers: number[]) =>
      numbers.reduce((state, number) => engineReducer(state, { type: 'status', status: shown(number) }), initialEngineState)
    expect(show([1, 3, 2]).status).toEqual(shown(3))
    const snapshot = sampleSnapshot()
    const late = engineReducer(show([2]), { type: 'snapshot', snapshot })
    expect(late).toMatchObject({ loaded: true, backend: 'test', status: shown(2) })
    const newer = { ...snapshot, status: shown(3) }
    expect(engineReducer(show([2]), { type: 'snapshot', snapshot: newer }).status).toEqual(shown(3))
  })

  it('never lets older settings, pads or playback replace newer ones', () => {
    const settings = (number: number) => ({ ...DEFAULT_SETTINGS, grabSeconds: number, number })
    const pads = (number: number) => ({ number, pads: makeEmptyPads().map((_, slot) => (slot === 0 ? { ...pad, seconds: number } : null)) })
    const playback = (number: number) => ({ number, sending: number % 2 === 1, previewing: false, saveArmed: false })
    const actions = (number: number): EngineAction[] => [
      { type: 'settings', settings: settings(number) },
      { type: 'pads', pads: pads(number) },
      { type: 'playback', playback: playback(number) },
    ]
    const shown = (state: EngineState) => ({ settings: state.settings, pads: state.pads, playback: state.playback })
    const show = (numbers: number[], from = initialEngineState) =>
      numbers.flatMap(actions).reduce(engineReducer, from)
    const expected = (number: number) => ({ settings: settings(number), pads: pads(number).pads, playback: playback(number) })
    expect(shown(show([5, 7, 6]))).toEqual(expected(7))

    const snapshot = { ...sampleSnapshot(), settings: settings(6), pads: pads(6), playback: playback(6) }
    const late = engineReducer(show([7]), { type: 'snapshot', snapshot })
    expect(late).toMatchObject({ loaded: true, backend: 'test', padsNumber: 7 })
    expect(shown(late)).toEqual(expected(7))
    const newer = { ...snapshot, settings: settings(8), pads: pads(8), playback: playback(8) }
    expect(shown(engineReducer(show([7]), { type: 'snapshot', snapshot: newer }))).toEqual(expected(8))
  })

  it('never lets an older talk state replace a newer one', () => {
    const talk = (number: number) => ({ number, micOpen: number % 2 === 1, holding: [], blocked: null })
    const show = (numbers: number[], from = initialEngineState) =>
      numbers.reduce((state, number) => engineReducer(state, { type: 'talk', talk: talk(number) }), from)
    expect(show([5, 7, 6]).talk).toEqual(talk(7))

    const snapshot = { ...sampleSnapshot(), talk: talk(6) }
    expect(engineReducer(show([7]), { type: 'snapshot', snapshot }).talk).toEqual(talk(7))
    const newer = { ...snapshot, talk: talk(8) }
    expect(engineReducer(show([7]), { type: 'snapshot', snapshot: newer }).talk).toEqual(talk(8))
  })

  it('never lets an older clip replace a newer one', () => {
    const clip = (number: number) => ({ number, clip: { id: `clip-${number}`, seconds: number, peaks: [], savedPath: null } })
    const show = (numbers: number[], from = initialEngineState) =>
      numbers.reduce((state, number) => engineReducer(state, { type: 'clip', clip: clip(number) }), from)
    expect(show([5, 7, 6]).clip).toEqual(clip(7).clip)

    // Read before any clip was grabbed.
    const none = { ...sampleSnapshot(), clip: { number: 6, clip: null } }
    expect(engineReducer(show([7]), { type: 'snapshot', snapshot: none }).clip).toEqual(clip(7).clip)
    const older = { ...sampleSnapshot(), clip: clip(6) }
    expect(engineReducer(show([7]), { type: 'snapshot', snapshot: older }).clip).toEqual(clip(7).clip)
    const newer = { ...sampleSnapshot(), clip: clip(8) }
    expect(engineReducer(show([7]), { type: 'snapshot', snapshot: newer }).clip).toEqual(clip(8).clip)
  })

  it('never lets an older device list replace a newer one', () => {
    const devices = (number: number) => ({
      number,
      devices: [{ id: `d${number}`, name: `Device ${number}`, direction: 'output' as const, isDefault: true, virtualCable: null }],
    })
    const show = (numbers: number[], from = initialEngineState) =>
      numbers.reduce((state, number) => engineReducer(state, { type: 'devices', devices: devices(number) }), from)
    expect(show([5, 7, 6]).devices).toEqual(devices(7).devices)

    const older = { ...sampleSnapshot(), devices: devices(6) }
    expect(engineReducer(show([7]), { type: 'snapshot', snapshot: older }).devices).toEqual(devices(7).devices)
    const newer = { ...sampleSnapshot(), devices: devices(8) }
    expect(engineReducer(show([7]), { type: 'snapshot', snapshot: newer }).devices).toEqual(devices(8).devices)
  })

  it('handles every event action immutably', () => {
    const loaded = engineReducer(initialEngineState, { type: 'snapshot', snapshot: sampleSnapshot() })
    const actions = [
      { type: 'status' as const, status: { number: 2, kind: 'stopped' as const, reason: 'Paused' } },
      { type: 'settings' as const, settings: { ...DEFAULT_SETTINGS, theme: 'dark' as const, number: 5 } },
      { type: 'devices' as const, devices: { number: 10, devices: [{ id: 'd', name: 'D', direction: 'output' as const, isDefault: true, virtualCable: null }] } },
      { type: 'clip' as const, clip: { number: 9, clip: { id: 'c', seconds: 2, peaks: [0.1], savedPath: null } } },
      { type: 'pads' as const, pads: { number: 6, pads: makeEmptyPads() } },
      { type: 'playback' as const, playback: { number: 7, sending: true, previewing: false, saveArmed: false } },
      { type: 'talk' as const, talk: { number: 8, micOpen: false, holding: ['v'], blocked: null } },
      { type: 'error' as const, id: 1, message: 'Nope' },
    ]
    let state = loaded
    actions.forEach((action) => {
      const before = state
      state = engineReducer(state, action)
      expect(state).not.toBe(before)
    })
    const kept = engineReducer(state, { type: 'clearError', id: 2 })
    expect(kept.notice?.message).toBe('Nope')
    const cleared = engineReducer(state, { type: 'clearError', id: 1 })
    expect(cleared.notice).toBeNull()
  })
})
