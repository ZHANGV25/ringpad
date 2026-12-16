import type { ThemePreference } from '../theme'

export type { ThemePreference }

export interface DeviceInfo {
  id: string
  name: string
  direction: 'output' | 'input'
  isDefault: boolean
  virtualCable: 'vbcable' | 'voicemod' | 'voicemeeter' | 'other' | null
}

export interface AudioApp {
  pid: number
  exe: string
  name: string
  active: boolean
  peak: number
}

/** An app recording from a microphone right now. */
export interface MicUser {
  pid: number
  exe: string
  name: string
  /** The microphone's name, as Windows lists it. */
  mic: string
  /** Whether that microphone is Ringpad's. */
  ringpad: boolean
}

export type SourceSetting =
  | { kind: 'default' }
  | { kind: 'device'; id: string }
  | { kind: 'app'; exe: string; name: string }

export interface Hotkeys {
  grab: string | null
  send: string | null
  sendAlt: string | null
  stop: string | null
  save: string | null
  talk: string | null
}

export type MicMode = 'open' | 'pushToTalk' | 'toggle'
/** How installing the bundled VB-CABLE ended. */
export type CableInstall = 'installed' | 'declined' | 'needsRestart'
export type PressTalkKeys = 'off' | 'clips' | 'clipsAndMic'

export interface Settings {
  theme: ThemePreference
  source: SourceSetting
  /** Plays a recorded output device in the headphones too (voice chat sent to a spare output). */
  relaySource: boolean
  virtualOutput: string | null
  mic: string | null
  micEnabled: boolean
  headphones: string | null
  sendVolume: number
  monitorVolume: number
  ducking: boolean
  historySeconds: number
  grabSeconds: number
  hotkeys: Hotkeys
  startMinimized: boolean
  startWithWindows: boolean
  clipRetentionDays: number
  firstRunDone: boolean
  micMode: MicMode
  pressTalkKeys: PressTalkKeys
  gameTalkKeys: string[]
  talkLeadMs: number
  talkTailMs: number
  talkOnlyApp: string | null
  /** New clips and imported sounds are brought to the same loudness (-18 LUFS). */
  evenLoudness: boolean
}

export type EngineStatus =
  | { kind: 'starting' }
  | { kind: 'running'; sourceLabel: string }
  /** The mic and clips work, but nothing is recorded until this app opens. */
  | { kind: 'waiting'; sourceLabel: string }
  | { kind: 'stopped'; reason: string }
  | { kind: 'needsSetup'; reason: string }

/** The number goes up with each change: of two statuses the one with the higher number is the newer. */
export type ShownStatus = EngineStatus & { number: number }

export interface ClipInfo {
  id: string
  seconds: number
  peaks: number[]
  savedPath: string | null
}

/**
 * What a press does to a pad's sound.
 * - restart: plays alone, cutting other sounds; pressing again starts it over.
 * - overlap: plays over other sounds; pressing again adds another copy.
 * - stop: plays over other sounds; pressing again stops it.
 * - loop: plays over other sounds, round and round, until pressed again.
 */
export type PlayMode = 'restart' | 'overlap' | 'stop' | 'loop'

export const PLAY_MODES: readonly PlayMode[] = ['restart', 'overlap', 'stop', 'loop']

export interface PadInfo {
  slot: number
  name: string
  seconds: number
  volume: number
  hotkey: string | null
  mode: PlayMode
  /** Whether the person's mic goes quiet while this pad sounds. */
  muteMic: boolean
  peaks: number[]
}

export interface Meters {
  source: number
  mic: number
  outgoing: number
}

export interface Playback {
  sending: boolean
  previewing: boolean
  saveArmed: boolean
  /** A pad being sent, when what is playing is a pad rather than the clip. */
  pad?: number | null
  /** Every pad sounding now, by slot. Several are true when pads overlap. */
  padsPlaying?: boolean[]
}

export interface TalkState {
  micOpen: boolean
  holding: string[]
  blocked: string | null
}

/**
 * Settings, pads, playback, the talk state, the clip and the devices carry a number that goes up with
 * each reading of any of them: of two settings, the one with the higher number is the newer, and so on.
 */
export type ShownSettings = Settings & { number: number }
export type ShownPlayback = Playback & { number: number }
export type ShownTalk = TalkState & { number: number }
export interface ShownPads {
  number: number
  pads: Array<PadInfo | null>
}
/** The last clip grabbed; `null` before the first. */
export interface ShownClip {
  number: number
  clip: ClipInfo | null
}
export interface ShownDevices {
  number: number
  devices: DeviceInfo[]
}

export interface Snapshot {
  /** This page's number. The backend counts up, so it can tell a closed window's changes from a newer one's. */
  page: number
  version: string
  backend: string
  status: ShownStatus
  settings: ShownSettings
  devices: ShownDevices
  clip: ShownClip
  pads: ShownPads
  playback: ShownPlayback
  virtualCaptureHint: string | null
  talk: ShownTalk
}

export type SettingsPatch = Partial<Settings>

export const DEFAULT_HOTKEYS: Hotkeys = {
  grab: 'f8',
  send: 'f7',
  sendAlt: 'mouse5',
  stop: 'f9',
  save: 'f6',
  talk: null,
}

export const DEFAULT_PAD_HOTKEYS: ReadonlyArray<string | null> = [
  'f1',
  'f2',
  'f3',
  'f4',
  null,
  null,
  null,
  null,
]

export const DEFAULT_SETTINGS: Settings = {
  theme: 'system',
  source: { kind: 'default' },
  relaySource: false,
  virtualOutput: null,
  mic: null,
  micEnabled: true,
  headphones: null,
  sendVolume: 0.5,
  monitorVolume: 0.6,
  ducking: true,
  historySeconds: 30,
  grabSeconds: 5,
  hotkeys: DEFAULT_HOTKEYS,
  startMinimized: false,
  startWithWindows: false,
  clipRetentionDays: 7,
  firstRunDone: false,
  micMode: 'open',
  pressTalkKeys: 'off',
  gameTalkKeys: ['v'],
  talkLeadMs: 100,
  talkTailMs: 250,
  talkOnlyApp: null,
  evenLoudness: true,
}

export const DEFAULT_TALK: TalkState = { micOpen: true, holding: [], blocked: null }

export function makeEmptyPads(): Array<PadInfo | null> {
  return Array.from({ length: 8 }, () => null)
}
