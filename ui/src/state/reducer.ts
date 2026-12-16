import { DEFAULT_TALK } from '../engine/types'
import type {
  ClipInfo,
  DeviceInfo,
  PadInfo,
  ShownPads,
  ShownPlayback,
  ShownSettings,
  ShownStatus,
  Snapshot,
  TalkState,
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
  clip: ClipInfo | null
  pads: Array<PadInfo | null>
  /** The number the pads came with. */
  padsNumber: number
  playback: ShownPlayback
  talk: TalkState
  virtualCaptureHint: string | null
  notice: Notice | null
}

export type EngineAction =
  | { type: 'snapshot'; snapshot: Snapshot }
  | { type: 'status'; status: ShownStatus }
  | { type: 'settings'; settings: ShownSettings }
  | { type: 'devices'; devices: DeviceInfo[] }
  | { type: 'clip'; clip: ClipInfo }
  | { type: 'pads'; pads: ShownPads }
  | { type: 'playback'; playback: ShownPlayback }
  | { type: 'talk'; talk: TalkState }
  | { type: 'error'; message: string; id: number }
  | { type: 'clearError'; id: number }

export const initialEngineState: EngineState = {
  loaded: false,
  version: '',
  backend: '',
  status: { number: 0, kind: 'starting' },
  settings: null,
  devices: [],
  clip: null,
  pads: Array.from({ length: 8 }, () => null),
  padsNumber: 0,
  playback: { number: 0, sending: false, previewing: false, saveArmed: false },
  talk: DEFAULT_TALK,
  virtualCaptureHint: null,
  notice: null,
}

/**
 * Events and snapshots can arrive the wrong way round, so an older status, settings or playback never
 * replaces a newer one.
 */
function newest<T extends { number: number }>(shown: T | null, next: T): T {
  return shown && next.number < shown.number ? shown : next
}

function withPads(state: EngineState, next: ShownPads): EngineState {
  return next.number < state.padsNumber ? state : { ...state, pads: next.pads, padsNumber: next.number }
}

export function engineReducer(state: EngineState, action: EngineAction): EngineState {
  switch (action.type) {
    case 'snapshot':
      return withPads(
        {
          ...state,
          loaded: true,
          version: action.snapshot.version,
          backend: action.snapshot.backend,
          status: newest(state.status, action.snapshot.status),
          settings: newest(state.settings, action.snapshot.settings),
          devices: action.snapshot.devices,
          clip: action.snapshot.clip,
          playback: newest(state.playback, action.snapshot.playback),
          talk: action.snapshot.talk,
          virtualCaptureHint: action.snapshot.virtualCaptureHint,
        },
        action.snapshot.pads,
      )
    case 'status':
      return { ...state, status: newest(state.status, action.status) }
    case 'settings':
      return { ...state, settings: newest(state.settings, action.settings) }
    case 'devices':
      return { ...state, devices: action.devices }
    case 'clip':
      return { ...state, clip: action.clip }
    case 'pads':
      return withPads(state, action.pads)
    case 'playback':
      return { ...state, playback: newest(state.playback, action.playback) }
    case 'talk':
      return { ...state, talk: action.talk }
    case 'error':
      return { ...state, notice: { id: action.id, message: action.message } }
    case 'clearError':
      return state.notice?.id === action.id ? { ...state, notice: null } : state
    default:
      return state
  }
}
