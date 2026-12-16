import { DEFAULT_TALK } from '../engine/types'
import type {
  ClipInfo,
  DeviceInfo,
  PadInfo,
  ShownClip,
  ShownDevices,
  ShownPads,
  ShownPlayback,
  ShownSettings,
  ShownStatus,
  ShownTalk,
  Snapshot,
} from '../engine/types'

export interface Notice {
  id: number
  message: string
}

export interface EngineState {
  loaded: boolean
  version: string
  backend: string
  status: ShownStatus
  settings: ShownSettings | null
  devices: DeviceInfo[]
  /** The number the devices came with. */
  devicesNumber: number
  clip: ClipInfo | null
  /** The number the clip came with. */
  clipNumber: number
  pads: Array<PadInfo | null>
  /** The number the pads came with. */
  padsNumber: number
  playback: ShownPlayback
  talk: ShownTalk
  virtualCaptureHint: string | null
  notice: Notice | null
}

export type EngineAction =
  | { type: 'snapshot'; snapshot: Snapshot }
  | { type: 'status'; status: ShownStatus }
  | { type: 'settings'; settings: ShownSettings }
  | { type: 'devices'; devices: ShownDevices }
  | { type: 'clip'; clip: ShownClip }
  | { type: 'pads'; pads: ShownPads }
  | { type: 'playback'; playback: ShownPlayback }
  | { type: 'talk'; talk: ShownTalk }
  | { type: 'error'; message: string; id: number }
  | { type: 'clearError'; id: number }

export const initialEngineState: EngineState = {
  loaded: false,
  version: '',
  backend: '',
  status: { number: 0, kind: 'starting' },
  settings: null,
  devices: [],
  devicesNumber: 0,
  clip: null,
  clipNumber: 0,
  pads: Array.from({ length: 8 }, () => null),
  padsNumber: 0,
  playback: { number: 0, sending: false, previewing: false, saveArmed: false },
  talk: { ...DEFAULT_TALK, number: 0 },
  virtualCaptureHint: null,
  notice: null,
}

/**
 * Events and snapshots can arrive the wrong way round, so an older status, settings, playback or talk
 * state never replaces a newer one.
 */
function newest<T extends { number: number }>(shown: T | null, next: T): T {
  return shown && next.number < shown.number ? shown : next
}

function withPads(state: EngineState, next: ShownPads): EngineState {
  return next.number < state.padsNumber ? state : { ...state, pads: next.pads, padsNumber: next.number }
}

function withClip(state: EngineState, next: ShownClip): EngineState {
  return next.number < state.clipNumber ? state : { ...state, clip: next.clip, clipNumber: next.number }
}

function withDevices(state: EngineState, next: ShownDevices): EngineState {
  return next.number < state.devicesNumber ? state : { ...state, devices: next.devices, devicesNumber: next.number }
}

export function engineReducer(state: EngineState, action: EngineAction): EngineState {
  switch (action.type) {
    case 'snapshot': {
      const { snapshot } = action
      const loaded: EngineState = {
        ...state,
        loaded: true,
        version: snapshot.version,
        backend: snapshot.backend,
        status: newest(state.status, snapshot.status),
        settings: newest(state.settings, snapshot.settings),
        playback: newest(state.playback, snapshot.playback),
        talk: newest(state.talk, snapshot.talk),
        virtualCaptureHint: snapshot.virtualCaptureHint,
      }
      return withDevices(withClip(withPads(loaded, snapshot.pads), snapshot.clip), snapshot.devices)
    }
    case 'status':
      return { ...state, status: newest(state.status, action.status) }
    case 'settings':
      return { ...state, settings: newest(state.settings, action.settings) }
    case 'devices':
      return withDevices(state, action.devices)
    case 'clip':
      return withClip(state, action.clip)
    case 'pads':
      return withPads(state, action.pads)
    case 'playback':
      return { ...state, playback: newest(state.playback, action.playback) }
    case 'talk':
      return { ...state, talk: newest(state.talk, action.talk) }
    case 'error':
      return { ...state, notice: { id: action.id, message: action.message } }
    case 'clearError':
      return state.notice?.id === action.id ? { ...state, notice: null } : state
    default:
      return state
  }
}
