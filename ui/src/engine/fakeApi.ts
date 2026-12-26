import type { EngineApi, FileDropEvent, Unsubscribe } from './api'
import { DEFAULT_PAD_HOTKEYS, DEFAULT_SETTINGS, DEFAULT_TALK, type AudioApp, type CableInstall, type MicUser, type ClipInfo, type DeviceInfo, type EngineStatus, type Meters, type PadInfo, type Playback, type PlayMode, type Settings, type SettingsPatch, type ShownClip, type ShownDevices, type ShownPads, type ShownPlayback, type ShownSettings, type ShownStatus, type ShownTalk, type Snapshot, type TalkState } from './types'
import type { EventName, EventPayloads, Listener } from './fakeEvents'
import { nextTalkState, talkEqual, validateTalkSettings } from './fakeTalk'
import { hotkeyAction, type HotkeyAction } from './fakeHotkeys'
import { cleanName, clamp, cloneClip, cloneDevices, clonePad, clonePads, cloneSettings, cloneTalk, makeApps, makeClip, makeDevices, makePad, makePeaks, requirePad, seededRandom, speechLevel, walk } from './fakeData'
interface FakeOptions {
  now?: () => number
  random?: () => number
  startTimers?: boolean
  settings?: Partial<Settings>
  firstRunDone?: boolean
  devices?: DeviceInfo[]
}
const LIVE_PEAKS = 300
/** In the dev preview, Discord picks up Ringpad's mic this long after setup first looks. */
const DISCORD_JOINS_MS = 4000
/** The two endpoints VB-CABLE adds, named as Windows lists them. */
const VB_CABLE_DEVICES: ReadonlyArray<DeviceInfo> = [
  { id: 'vb-output', name: 'CABLE Input (VB-Audio Virtual Cable)', direction: 'output', isDefault: false, virtualCable: 'vbcable' },
  { id: 'vb-input', name: 'CABLE Output (VB-Audio Virtual Cable)', direction: 'input', isDefault: false, virtualCable: 'vbcable' },
]
export class FakeEngineApi implements EngineApi {
  private readonly listeners = new Map<EventName, Set<(payload: never) => void>>()
  private readonly now: () => number
  private readonly random: () => number
  private meterTimer: number | null = null; private liveTimer: number | null = null; private previewTimer: number | null = null
  private clipCounter = 0
  private lastPadPlayed: number | null = null
  private meters: Meters = { source: 0.2, mic: 0.05, outgoing: 0 }
  private liveTick = 0
  private livePeaks: number[] = []
  private apps = makeApps()
  private devices: DeviceInfo[]
  private status: ShownStatus = { number: 1, kind: 'running', sourceLabel: 'your headphones' }
  private settings: Settings
  private talk: TalkState = cloneTalk(DEFAULT_TALK)
  private clip: ClipInfo | null = null
  private pads: Array<PadInfo | null> = Array.from({ length: 8 }, () => null)
  /** Pads whose name the person typed. A new sound leaves it alone. */
  private typedNames: ReadonlySet<number> = new Set()
  private playback: Playback = { sending: false, previewing: false, saveArmed: false }
  private readings = 0
  private keyCapture = false
  private heldKeys = new Set<string>()
  private toggledMicOpen = false
  private clipHolding = false
  private sendingTimer: number | null = null
  /** Pads playing over other sounds, by slot, with the timer that ends each (none for a loop). */
  private readonly voices = new Map<number, number | null>()
  private talkTailTimer: number | null = null
  private talkTestTimer: number | null = null
  public openedUrl: string | null = null
  public clipsFolderOpened = false
  /** Apps recording from a mic. With timers on (the dev preview), Discord picks Ringpad's mic a few seconds after the first look. */
  public micApps: MicUser[] = []
  private firstMicLook: number | null = null
  /** Set by setMicUsers: the test decides who listens, so Discord never joins on its own. */
  private scriptedMicUsers = false
  private readonly timers: boolean
  /** What the next VB-CABLE install reports; an Error makes it fail. */
  public nextCableInstall: CableInstall | Error = 'installed'
  constructor(options: FakeOptions = {}) {
    this.now = options.now ?? (() => Date.now())
    this.random = options.random ?? seededRandom(7)
    this.livePeaks = Array.from({ length: LIVE_PEAKS }, (_, index) => speechLevel(index, this.random))
    this.liveTick = LIVE_PEAKS
    this.devices = options.devices ?? makeDevices()
    this.timers = options.startTimers !== false
    this.settings = {
      ...DEFAULT_SETTINGS,
      ...options.settings,
      hotkeys: { ...DEFAULT_SETTINGS.hotkeys, ...options.settings?.hotkeys },
      firstRunDone: options.firstRunDone ?? options.settings?.firstRunDone ?? false,
    }
    this.settings.virtualOutput = this.settings.virtualOutput ?? 'vb-output'
    this.settings.headphones = this.settings.headphones ?? 'headphones'
    this.recomputeTalk(false)
    if (options.startTimers !== false) {
      this.meterTimer = window.setInterval(() => this.tickMeters(), 33)
      this.liveTimer = window.setInterval(() => this.tickLive(), 100)
    }
  }

  async getSnapshot(): Promise<Snapshot> {
    return {
      page: 1,
      version: '0.1.0',
      backend: 'fake',
      status: this.status,
      settings: this.shownSettings(),
      devices: this.shownDevices(),
      clip: this.shownClip(),
      pads: this.shownPads(),
      playback: this.shownPlayback(),
      virtualCaptureHint: 'CABLE Output (VB-Audio Virtual Cable)',
      talk: this.shownTalk(),
    }
  }

  async listDevices(): Promise<DeviceInfo[]> {
    this.emit('devices', this.shownDevices())
    return cloneDevices(this.devices)
  }
  async listAudioApps(): Promise<AudioApp[]> {
    this.apps = this.apps.map((app, index) => ({
      ...app,
      active: index === 0 ? true : app.active,
      peak: clamp(app.peak + (this.random() - 0.5) * 0.2),
    }))
    return this.apps.map((app) => ({ ...app }))
  }
  async micUsers(): Promise<MicUser[]> {
    this.firstMicLook ??= this.now()
    if (this.timers && !this.scriptedMicUsers && this.now() - this.firstMicLook > DISCORD_JOINS_MS) {
      this.micApps = [{ pid: 4242, exe: 'Discord.exe', name: 'Discord', mic: 'CABLE Output (VB-Audio Virtual Cable)', ringpad: true }]
    }
    return this.micApps.map((app) => ({ ...app }))
  }
  async updateSettings({ patch }: { patch: SettingsPatch }): Promise<Settings> {
    const next = {
      ...this.settings,
      ...patch,
      hotkeys: patch.hotkeys ? { ...this.settings.hotkeys, ...patch.hotkeys } : this.settings.hotkeys,
      gameTalkKeys: patch.gameTalkKeys ? [...patch.gameTalkKeys] : this.settings.gameTalkKeys,
    }
    validateTalkSettings(next, this.pads)
    this.settings = {
      ...next,
      hotkeys: { ...next.hotkeys },
      gameTalkKeys: [...next.gameTalkKeys],
    }
    if (this.settings.micMode !== 'toggle') this.toggledMicOpen = false
    this.emit('settings', this.shownSettings())
    this.recomputeTalk()
    return cloneSettings(this.settings)
  }
  async grabClip(): Promise<ClipInfo> {
    this.clipCounter += 1
    const seconds = this.settings.grabSeconds
    this.clip = makeClip(`clip-${this.now()}-${this.clipCounter}`, seconds, this.random)
    this.playback = { ...this.playback, previewing: true }
    this.emit('clip', this.shownClip())
    this.emit('playback', this.shownPlayback())
    this.previewTimer = window.setTimeout(() => {
      this.playback = { ...this.playback, previewing: false }
      this.emit('playback', this.shownPlayback())
    }, 450)
    return cloneClip(this.clip)
  }
  async previewClip(): Promise<void> {
    if (!this.clip) {
      throw new Error('No clip yet')
    }
    this.playback = { ...this.playback, previewing: true }
    this.emit('playback', this.shownPlayback())
    if (this.previewTimer !== null) window.clearTimeout(this.previewTimer)
    this.previewTimer = window.setTimeout(() => {
      this.playback = { ...this.playback, previewing: false }
      this.emit('playback', this.shownPlayback())
    }, this.clip.seconds * 1000)
  }
  async sendClip(): Promise<void> {
    if (!this.clip) {
      throw new Error('No clip yet')
    }
    this.startSending(this.clip.seconds, null)
  }

  async stopAll(): Promise<void> {
    this.playback = { sending: false, previewing: false, saveArmed: false }
    this.stopVoices()
    this.clipHolding = false
    this.toggledMicOpen = false
    if (this.sendingTimer !== null) window.clearTimeout(this.sendingTimer)
    this.sendingTimer = null
    this.clearTalkTimers()
    this.emit('playback', this.shownPlayback())
    this.recomputeTalk()
  }

  async saveClipToPad({ slot }: { slot: number }): Promise<PadInfo> {
    if (!this.clip) {
      throw new Error('No clip to save')
    }
    const pad = this.putSound(slot, `Pad ${slot + 1}`, this.clip.seconds, this.clip.peaks)
    this.playback = { ...this.playback, saveArmed: false }
    this.emit('pads', this.shownPads())
    this.emit('playback', this.shownPlayback())
    return clonePad(pad)
  }

  /** Puts a sound on a pad. Like the real engine, a pad that had one keeps its volume, key, mode, mic switch and a typed name. */
  private putSound(slot: number, name: string, seconds: number, peaks: number[]): PadInfo {
    const fresh = makePad(slot, name, seconds, peaks, DEFAULT_PAD_HOTKEYS[slot] ?? null)
    const before = this.pads[slot]
    const named = this.typedNames.has(slot) ? {} : { name }
    const pad = before ? { ...before, ...named, seconds: fresh.seconds, peaks: fresh.peaks } : fresh
    this.pads = this.pads.map((current, index) => (index === slot ? pad : current))
    return pad
  }

  async playPad({ slot }: { slot: number }): Promise<void> {
    if (!this.pads[slot]) {
      throw new Error('Pad is empty')
    }
    this.lastPadPlayed = slot
    const pad = requirePad(this.pads, slot)
    if (pad.mode === 'restart') {
      this.stopVoices()
      this.startSending(pad.seconds, slot)
      return
    }
    const toggles = pad.mode === 'stop' || pad.mode === 'loop'
    if (toggles && this.voices.has(slot)) {
      this.stopVoice(slot)
    } else {
      this.stopVoice(slot)
      const ends = pad.mode === 'loop' ? null : window.setTimeout(() => this.endVoice(slot), pad.seconds * 1000)
      this.voices.set(slot, ends)
    }
    this.emit('playback', this.shownPlayback())
  }

  async setPadMode({ slot, mode }: { slot: number; mode: PlayMode }): Promise<PadInfo> {
    const pad = requirePad(this.pads, slot)
    const next = { ...pad, mode }
    this.pads = this.pads.map((current, index) => (index === slot ? next : current))
    // A loop that is running would have no press left to stop it.
    this.endPad(slot)
    this.emit('pads', this.shownPads())
    return clonePad(next)
  }

  async setPadMuteMic({ slot, muteMic }: { slot: number; muteMic: boolean }): Promise<PadInfo> {
    const next = { ...requirePad(this.pads, slot), muteMic }
    this.pads = this.pads.map((current, index) => (index === slot ? next : current))
    this.emit('pads', this.shownPads())
    return clonePad(next)
  }

  private stopVoice(slot: number): void {
    const timer = this.voices.get(slot)
    if (timer != null) window.clearTimeout(timer)
    this.voices.delete(slot)
  }

  private endVoice(slot: number): void {
    if (!this.voices.has(slot)) return
    this.stopVoice(slot)
    this.emit('playback', this.shownPlayback())
  }

  /** Stops a pad wherever it plays: over other sounds, or alone. */
  private endPad(slot: number): void {
    this.endVoice(slot)
    if (this.playback.sending && this.playback.pad === slot) this.endSending()
  }

  private stopVoices(): void {
    for (const slot of [...this.voices.keys()]) this.stopVoice(slot)
  }

  /** The playback the UI sees: the send player's state plus the pads playing over it. */
  private withVoices(playback: Playback): Playback {
    const alone = playback.sending ? (playback.pad ?? null) : null
    const padsPlaying = this.pads.map((_, slot) => this.voices.has(slot) || alone === slot)
    const firstVoice = this.voices.size > 0 ? Math.min(...this.voices.keys()) : null
    return {
      ...playback,
      sending: playback.sending || this.voices.size > 0,
      pad: playback.sending ? alone : firstVoice,
      padsPlaying,
    }
  }

  async importPad({ slot, path }: { slot: number; path: string }): Promise<PadInfo> {
    const name = cleanName(path) || `Pad ${slot + 1}`
    const pad = this.putSound(slot, name, 2.8, makePeaks(120, slot + 9, this.random))
    this.emit('pads', this.shownPads())
    return clonePad(pad)
  }

  /** What the next file picker returns; null is closing it without a file. */
  public nextPickedFile: string | null = 'C:/Sounds/Air horn.mp3'

  async pickSoundFile(): Promise<string | null> {
    return this.nextPickedFile
  }

  async renamePad({ slot, name }: { slot: number; name: string }): Promise<PadInfo> {
    const pad = requirePad(this.pads, slot)
    const own = `Pad ${slot + 1}`
    const next = { ...pad, name: name.trim() || own }
    if (next.name !== pad.name) this.noteTypedName(slot, next.name !== own)
    this.pads = this.pads.map((current, index) => (index === slot ? next : current))
    this.emit('pads', this.shownPads())
    return clonePad(next)
  }

  private noteTypedName(slot: number, typed: boolean): void {
    const others = [...this.typedNames].filter((other) => other !== slot)
    this.typedNames = new Set(typed ? [...others, slot] : others)
  }

  async setPadVolume({ slot, volume }: { slot: number; volume: number }): Promise<PadInfo> {
    const pad = requirePad(this.pads, slot)
    const next = { ...pad, volume: clamp(volume) }
    this.pads = this.pads.map((current, index) => (index === slot ? next : current))
    this.emit('pads', this.shownPads())
    return clonePad(next)
  }

  async setPadHotkey({ slot, hotkey }: { slot: number; hotkey: string | null }): Promise<PadInfo> {
    const pad = requirePad(this.pads, slot)
    const next = { ...pad, hotkey }
    this.pads = this.pads.map((current, index) => (index === slot ? next : current))
    this.emit('pads', this.shownPads())
    return clonePad(next)
  }

  async clearPad({ slot }: { slot: number }): Promise<void> {
    this.endPad(slot)
    this.noteTypedName(slot, false)
    this.pads = this.pads.map((current, index) => (index === slot ? null : current))
    this.emit('pads', this.shownPads())
  }

  async beginKeyCapture(): Promise<void> {
    this.keyCapture = true
  }

  async cancelKeyCapture(): Promise<void> {
    this.keyCapture = false
  }

  async playTestTone(): Promise<void> {
    this.meters = { ...this.meters, outgoing: 0.92 }
    this.emit('meters', { ...this.meters })
  }

  async openExternal({ url }: { url: string }): Promise<void> {
    if (!url.startsWith('https://')) {
      throw new Error('Only https links can be opened')
    }
    this.openedUrl = url
  }

  async openClipsFolder(): Promise<void> {
    this.clipsFolderOpened = true
  }

  async installVirtualMic(): Promise<CableInstall> {
    const outcome = this.nextCableInstall
    if (outcome instanceof Error) throw outcome
    if (outcome === 'installed' && !this.devices.some((device) => device.virtualCable === 'vbcable')) {
      this.devices = [...this.devices, ...VB_CABLE_DEVICES]
      this.emit('devices', this.shownDevices())
    }
    return outcome
  }

  async testTalkKeys(): Promise<void> {
    if (this.talk.blocked) {
      throw new Error(this.talk.blocked)
    }
    if (this.talkTestTimer !== null) window.clearTimeout(this.talkTestTimer)
    this.talkTestTimer = window.setTimeout(() => {
      this.talkTestTimer = null
      this.recomputeTalk()
    }, 2000)
    this.recomputeTalk()
  }

  onStatus: EngineApi['onStatus'] = (handler) => this.subscribe('status', handler)
  onMeters: EngineApi['onMeters'] = (handler) => this.subscribe('meters', handler)
  onLive: EngineApi['onLive'] = (handler) => this.subscribe('live', handler)
  onClip: EngineApi['onClip'] = (handler) => this.subscribe('clip', handler)
  onPads: EngineApi['onPads'] = (handler) => this.subscribe('pads', handler)
  onPlayback: EngineApi['onPlayback'] = (handler) => this.subscribe('playback', handler)
  onDevices: EngineApi['onDevices'] = (handler) => this.subscribe('devices', handler)
  onSettings: EngineApi['onSettings'] = (handler) => this.subscribe('settings', handler)
  onKeyCaptured: EngineApi['onKeyCaptured'] = (handler) => this.subscribe('key-captured', handler)
  onError: EngineApi['onError'] = (handler) => this.subscribe('error', handler)
  onTalk: EngineApi['onTalk'] = (handler) => this.subscribe('talk', handler)
  onFileDrop: EngineApi['onFileDrop'] = (handler) => this.subscribe('file-drop', handler)
  simulateKey(key: string): void {
    if (this.keyCapture) {
      this.keyCapture = false
      this.emit('key-captured', { key })
      return
    }
    this.simulateKeyDown(key)
    this.simulateKeyUp(key)
  }

  /** A global key going down: key capture takes it first, then the talk key, then the hotkeys. */
  simulateKeyDown(key: string): void {
    if (this.keyCapture) {
      this.keyCapture = false
      this.emit('key-captured', { key })
      return
    }
    if (key === this.settings.hotkeys.talk) {
      this.pressTalkKey(key)
      return
    }
    const action = hotkeyAction(key, this.settings, this.pads)
    if (action) {
      // Like the real engine, a hotkey that cannot run says why in an error event.
      this.runHotkey(action).catch((error: unknown) => this.emitError(error instanceof Error ? error.message : String(error)))
    }
  }

  private pressTalkKey(key: string): void {
    if (this.settings.micMode === 'open') {
      return
    }
    if (this.settings.micMode === 'pushToTalk') {
      this.heldKeys = new Set([...this.heldKeys, key])
    } else if (!this.heldKeys.has(key)) {
      this.toggledMicOpen = !this.toggledMicOpen
      this.heldKeys = new Set([...this.heldKeys, key])
    }
    this.recomputeTalk()
  }

  simulateKeyUp(key: string): void {
    if (!this.heldKeys.has(key)) {
      return
    }
    this.heldKeys = new Set([...this.heldKeys].filter((item) => item !== key))
    this.recomputeTalk()
  }

  /** The preview a new clip plays is over, without waiting for it. */
  simulatePreviewEnd(): void {
    if (this.previewTimer !== null) window.clearTimeout(this.previewTimer)
    this.previewTimer = null
    this.playback = { ...this.playback, previewing: false }
    this.emit('playback', this.shownPlayback())
  }

  emitError(message: string): void {
    this.emit('error', { message })
  }

  simulateTalkBlocked(message: string | null): void {
    this.talk = { ...this.talk, blocked: message }
    this.emit('talk', this.shownTalk())
  }

  emitFileDrop(event: FileDropEvent): void {
    this.emit('file-drop', event)
  }

  /** What the save hotkey does in the real engine: the next pad key saves the clip. */
  armSave(): void {
    this.setSaveArmed(true)
  }

  simulateStatus(status: EngineStatus): void {
    this.status = { ...status, number: this.status.number + 1 }
    this.emit('status', this.status)
  }

  /**
   * Windows' device list changed: a device was plugged in, removed or made the default. `silent`
   * leaves the UI to find out on its next listDevices, as after a change the engine missed.
   */
  simulateDevices(devices: DeviceInfo[], { silent = false }: { silent?: boolean } = {}): void {
    this.devices = cloneDevices(devices)
    if (!silent) this.emit('devices', this.shownDevices())
  }

  /** The apps playing sound that the next listAudioApps (Refresh apps) reports. */
  setAudioApps(apps: AudioApp[]): void {
    this.apps = apps.map((app) => ({ ...app }))
  }

  /** Who records from a mic from now on. Discord no longer picks Ringpad's mic on its own. */
  setMicUsers(users: MicUser[]): void {
    this.scriptedMicUsers = true
    this.micApps = users.map((user) => ({ ...user }))
  }

  /** Whether the next key press goes to key capture instead of the hotkeys. */
  isCapturingKeys(): boolean {
    return this.keyCapture
  }

  simulateLive(peaks: number[]): void {
    this.livePeaks = [...peaks]
    this.emit('live', { peaks: [...peaks] })
  }

  simulateMeters(meters: Meters): void {
    this.meters = { ...meters }
    this.emit('meters', { ...meters })
  }

  lastPad(): number | null {
    return this.lastPadPlayed
  }

  dispose(): void {
    if (this.meterTimer !== null) window.clearInterval(this.meterTimer)
    if (this.liveTimer !== null) window.clearInterval(this.liveTimer)
    if (this.previewTimer !== null) window.clearTimeout(this.previewTimer)
    if (this.sendingTimer !== null) window.clearTimeout(this.sendingTimer)
    this.clearTalkTimers()
  }

  private subscribe<K extends EventName>(name: K, handler: Listener<K>): Unsubscribe {
    const set = this.listeners.get(name) ?? new Set<(payload: never) => void>()
    set.add(handler as (payload: never) => void)
    this.listeners.set(name, set)
    return () => set.delete(handler as (payload: never) => void)
  }

  private emit<K extends EventName>(name: K, payload: EventPayloads[K]): void {
    this.listeners.get(name)?.forEach((handler) => handler(payload as never))
  }

  /** Like the real engine, each reading of settings, pads, playback, talk, the clip or the devices has a higher number than the one before. */
  private nextReading(): number {
    this.readings += 1
    return this.readings
  }

  private shownSettings(): ShownSettings {
    return { ...cloneSettings(this.settings), number: this.nextReading() }
  }

  private shownPads(): ShownPads {
    return { number: this.nextReading(), pads: clonePads(this.pads) }
  }

  private shownPlayback(): ShownPlayback {
    return { ...this.withVoices(this.playback), number: this.nextReading() }
  }

  private shownTalk(): ShownTalk {
    return { ...cloneTalk(this.talk), number: this.nextReading() }
  }

  private shownClip(): ShownClip {
    return { number: this.nextReading(), clip: this.clip ? cloneClip(this.clip) : null }
  }

  private shownDevices(): ShownDevices {
    return { number: this.nextReading(), devices: cloneDevices(this.devices) }
  }

  private tickMeters(): void {
    this.meters = {
      source: walk(this.meters.source, this.random),
      mic: this.settings.micEnabled && this.talk.micOpen ? walk(this.meters.mic, this.random) * 0.5 : 0,
      outgoing: this.playback.sending ? walk(this.meters.outgoing || 0.4, this.random) : this.meters.outgoing * 0.82,
    }
    this.emit('meters', { ...this.meters })
  }

  private tickLive(): void {
    this.liveTick += 1
    this.livePeaks = [...this.livePeaks.slice(1 - LIVE_PEAKS), speechLevel(this.liveTick, this.random)]
    this.emit('live', { peaks: [...this.livePeaks] })
  }

  private async runHotkey(action: HotkeyAction): Promise<void> {
    if (action.kind === 'grab') await this.grabClip()
    else if (action.kind === 'send') await this.sendClip()
    else if (action.kind === 'stop') await this.stopAll()
    else if (action.kind === 'save') this.setSaveArmed(!this.playback.saveArmed)
    else await this.pressPad(action.slot)
  }

  /** While save is armed a pad key saves the clip into that pad; otherwise it plays the pad. */
  private async pressPad(slot: number): Promise<void> {
    if (!this.playback.saveArmed) {
      await this.playPad({ slot })
    } else if (this.clip) {
      await this.saveClipToPad({ slot })
    } else {
      this.setSaveArmed(false)
    }
  }

  private setSaveArmed(saveArmed: boolean): void {
    this.playback = { ...this.playback, saveArmed }
    this.emit('playback', this.shownPlayback())
  }

  /** Plays for as long as the sound lasts, like the real engine. */
  private startSending(seconds: number, pad: number | null): void {
    this.playback = { sending: true, previewing: false, saveArmed: this.playback.saveArmed, pad }
    // The send player is one sound at a time: what starts there plays alone.
    this.stopVoices()
    this.clipHolding = true
    if (this.sendingTimer !== null) window.clearTimeout(this.sendingTimer)
    this.sendingTimer = window.setTimeout(() => this.endSending(), seconds * 1000)
    this.emit('playback', this.shownPlayback())
    this.recomputeTalk()
  }

  private endSending(): void {
    if (this.sendingTimer !== null) window.clearTimeout(this.sendingTimer)
    this.sendingTimer = null
    this.playback = { ...this.playback, sending: false, pad: null }
    this.emit('playback', this.shownPlayback())
    this.releaseClipAfterTail()
  }

  private releaseClipAfterTail(): void {
    if (this.talkTailTimer !== null) window.clearTimeout(this.talkTailTimer)
    this.talkTailTimer = window.setTimeout(() => {
      this.talkTailTimer = null
      this.clipHolding = false
      this.recomputeTalk()
    }, this.settings.talkTailMs)
  }

  private clearTalkTimers(): void {
    if (this.talkTailTimer !== null) window.clearTimeout(this.talkTailTimer)
    if (this.talkTestTimer !== null) window.clearTimeout(this.talkTestTimer)
    this.talkTailTimer = null
    this.talkTestTimer = null
  }

  private recomputeTalk(emitChange = true): void {
    const next = nextTalkState({
      settings: this.settings,
      current: this.talk,
      heldKeys: this.heldKeys,
      toggledMicOpen: this.toggledMicOpen,
      clipHolding: this.clipHolding,
      testingKeys: this.talkTestTimer !== null,
    })
    if (!talkEqual(this.talk, next)) {
      this.talk = next
      if (emitChange) this.emit('talk', this.shownTalk())
    } else {
      this.talk = next
    }
  }
}

export function createFakeApi(options?: FakeOptions): FakeEngineApi {
  return new FakeEngineApi(options)
}
