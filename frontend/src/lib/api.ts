// Typed wrappers over the app's JSON API (crates/mssb-editor/src/routes).

export interface EntrySummary {
  id: number; offset: number; disc_size: number; size: number; compressed: boolean;
  lookback_bits: number; repeat_bits: number; kind: string; ntex: number; nsec: number; naud: number;
  module: string; symbol: string; archive: string; name: string; refs: string[];
  label: string; names: string[]; known: string; thumb: number; twin: number; tag: string; category: string; path: string;
}
export interface Texture { n: number; section: number | null; index: number; width: number; height: number; fmt: string; mips: number; offset: number; size: number; tlut: number; flags: string }
export interface Section { index: number; offset: number; size: number; kind: string; magic: number; ntex: number }
export interface AudioStream { pos: number; kind: string; rate: number; channels: number; seconds: number; samples: number; loop: boolean; label?: string; note?: number }
/** `name`: what the decomp says the effect is, when it does. */
export interface SfxInfo { id: number; name: string | null; symbol: string | null; note: string; probable: boolean; macro: number; priority: number; streams: number[] }
export interface SongInfo { n: number; name?: string; offset: number; bpm: number; tracks: number; notes: number; seconds: number; tempo: number; channels: number[] }
export interface TextSize { width: number; lines: number }
/** `japanese`: letters are full-width characters. `edit` is each string as text to edit, `locked` the strings that aren't text, `why_not` why none can be edited. */
export interface TextDoc { count: number; strings: TextString[]; font: boolean; colours: string[]; edit: string[]; locked: number[]; why_not: string | null; japanese: boolean }
export interface TextString { n: number; text: string; tokens: [string, string][]; codes: number }
export interface StatRow { char_id: number; name: string; fielding_flags: number; fielding_abilities: string[]; class_name: string; chemistry: number[]; spare: string; [field: string]: any }
export interface Lineup { n: number; members: number[]; tail: string }
export interface RosterData { stats: StatRow[]; lineups: Lineup[]; names: string[]; abilities: string[]; fields: string[] }
export interface StructInfo { size: number; strides: { stride: number; score: number }[]; stride: number; columns: string[] }
export interface GroupInfo { id: number; type: number; kind: string; samples: number; sfx: number }
export interface ModelInfo { section: number; offset: number; meshes: string[]; triangles: number; textures: number[] }
export interface BankInfo { key: string; entry: number; section: number; label: string; sequences: number | null; model?: number | null }
export interface EntryDetail extends EntrySummary {
  file_kind: string; hvqm4: Record<string, string | number> | null; sections: Section[]; textures: Texture[];
  audio: AudioStream[]; sfx: SfxInfo[]; songs: SongInfo[]; group: GroupInfo | null; text: { count: number } | null; roster: { rows: number; lineups: number } | null; models: ModelInfo[]; banks: BankInfo[]; parts: string[]; variants: { slot: number; name: string; entry: number }[]; file_name: string;
  dolphin_names: string[];
  copies?: number[];   // identical files, replaced and restored together with this one
}
export interface IndexDoc { meta: Record<string, any>; archive: string | null; archive_size: number; entries: EntrySummary[]; error?: string }
export interface Release { key: string; word: string; extracted: boolean }
/** What starting and building a code mod finds on this computer. */
export interface ModTools { git: boolean; python: boolean; ninja: boolean; folder: string }
export interface GameInfo {
  setting: string | null; layout: string; iso: string | null; files_dir: string | null; sys_dir: string | null; dol: string | null;
  archive: string | null; archive_source: string | null; writable: boolean; project?: boolean; takes_disc?: boolean;
  release?: string; releases?: Release[];   // what a decomp folder is open as, and what it can be
  ok: boolean; problem: string; entries: number;
  error?: string | null; default_dump?: string | null; edit_ready?: boolean;
  version: string | null; version_name: string | null; region: string | null; demo: boolean;
  indexed?: boolean; index_stale?: boolean; index_built?: string | null; index_path?: string | null;
}
export interface CatalogGroup { id: string; name: string; items: number[]; thumb: string | null }
export interface CatalogCategory { id: string; name: string; count: number; groups: CatalogGroup[] }
export interface Catalog { categories: CatalogCategory[]; names: Record<string, string> }
export interface Track {
  file: string; label: string; custom: boolean; category: string; exists: boolean; size: number; seconds: number;
  modified: boolean; entry: number | null;
}
export interface MusicInfo { root: string | null; tracks: Track[]; backends: string[] }
export interface Job { id: string; state: 'running' | 'done' | 'error' | 'stopped'; progress: number; note?: string; error?: string; result?: any; dest?: string; track?: string; log?: string[] }
export interface EmulatorState { path: string | null; configured: boolean; exists: boolean }
export interface ReplaceResult { path?: string; offset: number; disc_size: number; size: number; in_place: boolean; descriptors: number }
export interface ReplacedTexture { n: number; width: number; height: number; fmt: string; levels: number; source_width: number; source_height: number; resized: boolean; palette: number; truncated: number }
export interface SlotInfo { slot: number; name: string; clone_of: number | null; clone_of_name: string | null; copy: boolean | null; inplace: number }
export interface CloneResult { source: number; target: number; copy: boolean; copied: number; inplace: string[]; shared: number; appended_bytes: number; source_name: string; target_name: string }
export interface MovieInfo { ready: boolean; helper: boolean; job: string | null; ffmpeg: boolean; mp4_job: string | null; frames_size?: number; width?: number; height?: number; frames?: number; fps?: number; sample_rate?: number }
export interface FsListing { path: string; parent: string | null; dirs: string[]; files: { name: string; size: number }[]; layout: string }
export interface RosterSlot { slot: number; name: string }
export interface RosterEntry { id: number; name: string; slot: number; slots: RosterSlot[]; thumb: number | null; model_entry: number | null; sound_entry: number | null; variants: number }
export interface RosterModel { role: string; entry: number; section: number; meshes: string[]; triangles: number; textures: number; size: number; models: ModelInfo[]; poses?: number; bat_pose?: number | null }
export interface RosterVariant { slot: number; name: string; texture_entry: number | null; own: boolean; models: Record<string, number> | null }
export interface RosterBank { key: string; entry: number; track: number; category: string; label: string; sequences: string[]; playable: number; named: boolean }
export interface RosterSounds { entry: number; group: number | null; samples: { n: number; seconds: number; rate: number; label: string }[]; sfx: SfxInfo[] }
export interface RosterFile { entry: number; role: string; kind: string; size: number; slot: number | null; textures: number; audio: number }
export interface SoundGroup { entry: number; group: number | null; kind: string; character: string | null; stadium: string | null; name: string; samples: number; sfx: number; seconds: number }
export interface StadiumFile { entry: number; textures: number; size: number; slots?: number[]; sky?: { rgb: number[]; night: boolean } | null; models?: { section: number; meshes: string[]; triangles: number; textures: number }[]; triangles?: number; sections?: number }
export interface PropSpot { pos: number[]; rot: number; scale: number[] }
// a prop pack's model: `fixed` = the pack's own actor places it; `instances` = where game.rel stands its copies; `when` = the sky it is for
export interface PropModel { title: string; section: number; meshes: string[]; triangles: number; textures: number; fixed: boolean; instances: PropSpot[]; when: 'day' | 'night' | null; banks: { key: string; name: string }[] }
export interface StadiumProp { entry: number; name: string; triangles: number; textures: number; models: PropModel[]; banks: BankInfo[] }
export interface StadiumEntry { id: number; name: string; files: StadiumFile[]; thumb: number | null }
export interface StadiumDetail extends StadiumEntry { props: StadiumProp[] }   // props: the park's prop pack (waves, Chain Chomps, barrels...)
export interface UpdateStatus { current: string; latest: string | null; available: boolean; asset: { name: string; url: string; size: number } | null; notes: string; url: string; checked_at: number; error: string | null; can_install: boolean }
export interface UpdateInfo { version: string; releases: string; check_updates: boolean; repo: string; status: UpdateStatus | null }
export interface RosterDetail extends Omit<RosterEntry, 'variants'> {
  models: RosterModel[]; variants: RosterVariant[]; parts: RosterModel[]; banks: RosterBank[]; sounds: RosterSounds | null; files: RosterFile[]; viewer_parts: string[]
}

// Where the game's source uses a table of data, from the public decompilation.
export interface CodeUse { file: string; line: number; fn: string | null }
export interface FileUse { table: string; module: string; offset: number; file: string | null; line: number | null; debug: boolean; by: CodeUse[]; by_total: number }
export type Cell = number | string | null
export interface TableInfo {
  key: string; name: string; title: string | null; group: string; module: string; file: string | null; line: number | null; type: string;
  dims: number[]; count: number; note: string | null; help: string; curated: boolean; about: 'stadium' | 'character' | null; changed: boolean
}
export interface TableData {
  table: TableInfo; rows: string[]; cols: string[]; unit: string | null; help: string | null; values: Cell[]; original: Cell[];
  room: number[]   // the most bytes each string takes; empty for a table of numbers
  choices: { value: number; name: string; label: string }[][]   // lists of named numbers
  choose: (number | null)[]   // the list each value picks from; empty for a table without any
  plain: number[]   // the values to show as a number even if their list has a name for it
 
  locked: number[]; editable: boolean; why_not: string | null;
  shared: string[]; shared_count: number   // the other releases a change reaches too, and how many of the values
  by: CodeUse[]; by_total: number
}
export interface StatChange { row: number; field: string; value: number }
const send = (body: unknown): RequestInit => ({ method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) })

/** A file a decomp folder adds to the game. */
export interface AddedFile {
  name: string; c_name: string; header: string; stream: boolean
  // of a sound group made from WAV files: C names and files in order, and bytes of audio memory:
  // what it takes, and what the game leaves free in its fullest scene
  sounds: { group: string; names: string[]; files: string[]; memory: number; free: number; scene: string } | null
  copy: string | null; copy_id: number | null
  pictures: [number, string][]      // of a copy: the textures with a PNG of the mod's own
  made_by_build: { path: string; there: boolean } | null
  files: string[]; used_in: string[]; built: number | null
}
interface Changed { ok: boolean; id: number | null }
/** The name C code has for an added file, as the backend makes it. */
export const cNameOf = (name: string, stream = false) =>
  (stream ? 'ADDED_STREAM_' : 'ADDED_ASSET_') + name.split(/[^A-Za-z0-9]+/).filter(Boolean).join('_').toUpperCase()

/** An instrument or drum kit that the game's songs play with. */
export interface Instrument { number: number; drums: boolean }
export interface SongPart { name: string; notes: number; low: number; high: number; first: number; last: number; programs: number[]; volume: boolean; pan: boolean; reverb: boolean }
/** null: as in the file. `later` and the loop are in quarter notes. */
export interface SongPartSettings { skip: boolean; instrument: Instrument | null; volume: number | null; pan: number | null; reverb: number | null; later: number }
export interface SongSettings {
  parts: SongPartSettings[]
  tempo: 'file' | 'original' | { bpm: number }
  repeat: 'none' | 'file' | 'original' | { at: [number, number] }
}
/** What MIDI files hold, and what they become in place of a song. */
export interface SongPlan {
  parts: SongPart[]; settings: SongSettings; instruments: (Instrument & { sound: string; drum_names: string[] })[]
  tempo: number | null; original_tempo: number; repeat: [number, number] | null; original_repeat: [number, number] | null
  bar: number; notes: string[]; seconds: number; original_seconds: number
}

/** An imported song as the game would play it, as WAV. */
export async function songPreview(id: number, n: number, fd: FormData): Promise<Blob> {
  const r = await fetch(`/api/entry/${id}/song/${n}/preview`, { method: 'POST', body: fd })
  if (!r.ok) throw new Error((await r.json()).error)
  return r.blob()
}

async function j<T>(url: string, init?: RequestInit): Promise<T> {
  const r = await fetch(url, init)
  const d = await r.json()
  if (!r.ok && d && d.error) throw new Error(d.error)
  return d as T
}

/** How far the edits move the game's code in memory. */
export interface Moved { total: number; files: { id: number; path: string; bytes: number }[]; letters: number | null }

/** An edit that Undo or Redo would change: `Replace texture 3 in`, and the file or thing it was. */
export interface Done { what: string; entry: number | null; name: string }

export const api = {
  undoState: () => j<{ undo: Done | null; redo: Done | null }>('/api/undo'),
  undo: () => j<{ done: Done }>('/api/undo', { method: 'POST' }),
  redo: () => j<{ done: Done }>('/api/redo', { method: 'POST' }),
  undoJoin: (what: string) => j<{ ok: boolean }>('/api/undo/join?what=' + encodeURIComponent(what), { method: 'POST' }),
  undoEnd: () => j<{ ok: boolean }>('/api/undo/end', { method: 'POST' }),
  index: () => j<IndexDoc>('/api/index'),
  game: () => j<GameInfo>('/api/game'),
  setGame: (path: string) => j<GameInfo>('/api/game?path=' + encodeURIComponent(path), { method: 'POST' }),
  dumpGame: (only: string) => j<{ job: string }>('/api/game/dump?only=' + encodeURIComponent(only), { method: 'POST' }),
  indexGame: () => j<{ job: string }>('/api/game/index', { method: 'POST' }),
  fs: (path: string) => j<FsListing>('/api/fs?path=' + encodeURIComponent(path)),
  job: (id: string) => j<Job>('/api/job/' + id),
  cancelJob: (id: string) => j<{ ok: boolean }>(`/api/job/${id}/cancel`, { method: 'POST' }),
  emulator: () => j<EmulatorState>('/api/emulator'),
  setEmulator: (path: string) => j<EmulatorState>('/api/emulator?path=' + encodeURIComponent(path), { method: 'POST' }),
  build: () => j<{ job: string }>('/api/build', { method: 'POST' }),
  setRelease: (key: string) => j<GameInfo>('/api/decomp/release?key=' + encodeURIComponent(key), { method: 'POST' }),
  extractDisc: (path: string) => j<{ job: string }>('/api/decomp/extract', { method: 'POST', body: path }),
  modTools: () => j<ModTools>('/api/mod/tools'),
  startMod: (folder: string, fork: string, disc: string) => j<{ job: string }>('/api/mod/start', send({ folder, fork, disc })),
  play: (made = false) => j<{ pid: number; emulator: string; target: string; stale: boolean; without_edits: boolean }>('/api/play' + (made ? '?made=1' : ''), { method: 'POST' }),
  makeIso: (path: string) => j<{ job: string }>('/api/iso', { method: 'POST', body: path }),
  catalog: () => j<Catalog>('/api/catalog'),
  entry: (id: number) => j<EntryDetail>('/api/entry/' + id),
  text: (id: number) => j<TextDoc>(`/api/entry/${id}/text`),
  textPreview: (id: number, n: number, text: string, style: number) =>
    j<{ size: TextSize | null; was: TextSize | null }>(`/api/entry/${id}/text/${n}/preview?style=${style}&text=${encodeURIComponent(text)}`),
  moved: () => j<Moved | null>('/api/moved'),
  saveText: (id: number, changes: Record<number, string>) => j<{ ok: boolean }>(`/api/entry/${id}/text`, send({ changes })),
  textSearch: (q: string) => j<{ q: string; matches: { entry: number; n: number; text: string }[] }>(`/api/text/search?q=${encodeURIComponent(q)}`),
  rosterData: (id: number) => j<RosterData>(`/api/entry/${id}/roster`),
  struct: (id: number, stride?: number) => j<StructInfo>(`/api/entry/${id}/struct${stride ? '?stride=' + stride : ''}`),
  hex: (id: number, offset: number, length = 4096) => j<{ offset: number; total: number; hex: string }>(`/api/entry/${id}/hex?offset=${offset}&length=${length}`),
  extract: (id: number, opts: { png?: boolean; wav?: boolean; model?: string; dolphin?: boolean; sf2?: boolean }) =>
    j<{ written: string[]; dolphin_pack: string }>(`/api/entry/${id}/extract?${opts.png ? 'png=1' : ''}${opts.wav ? '&wav=1' : ''}${opts.model ? '&model=' + opts.model : ''}${opts.dolphin ? '&dolphin=1' : ''}${opts.sf2 ? '&sf2=1' : ''}`),
  music: () => j<MusicInfo>('/api/music'),
  musicJob: (id: string) => j<Job>('/api/music/job/' + id),
  musicRestore: (track: string) => j<{ ok: boolean }>('/api/music/restore?track=' + encodeURIComponent(track), { method: 'POST' }),
  musicRoot: (path: string) => j<{ root: string }>('/api/music/root?path=' + encodeURIComponent(path), { method: 'POST' }),
  musicInstall: (fd: FormData) => j<{ job: string }>('/api/music/install', { method: 'POST', body: fd }),
  modified: () => j<{ ids: number[]; edited: number[]; tables: string[]; clones: SlotInfo[] }>('/api/modified'),
  uses: (id: number) => j<{ commit: string | null; uses: FileUse[] }>(`/api/entry/${id}/uses`),
  tables: () => j<{ version_ok: boolean; commit: string | null; tables: TableInfo[] }>('/api/tables'),
  table: (key: string) => j<TableData>('/api/table?key=' + encodeURIComponent(key)),
  saveTable: (key: string, changes: Record<number, number | string>) => j<TableData>('/api/table?key=' + encodeURIComponent(key), send({ changes })),
  restoreTable: (key: string) => j<TableData>('/api/table/restore?key=' + encodeURIComponent(key), { method: 'POST' }),
  saveStats: (id: number, changes: StatChange[]) => j<{ ok: boolean }>(`/api/entry/${id}/roster`, send({ changes })),
  replace: (id: number, fd: FormData) => j<ReplaceResult>(`/api/entry/${id}/replace`, { method: 'POST', body: fd }),
  replaceTexture: (id: number, n: number, fd: FormData, resize = false) =>
    j<ReplaceResult & { texture: ReplacedTexture }>(`/api/entry/${id}/tex/${n}/replace${resize ? '?resize=1' : ''}`, { method: 'POST', body: fd }),
  modelReplace: (id: number, sec: number) => j<{ why: string | null; stadium: boolean; skeleton: boolean; shapes: boolean }>(`/api/entry/${id}/model/${sec}/replace`),
  songPlan: (id: number, n: number, fd: FormData) => j<SongPlan>(`/api/entry/${id}/song/${n}/plan`, { method: 'POST', body: fd }),
  songImport: (id: number, n: number, fd: FormData) => j<ReplaceResult & { song: { notes: string[] } }>(`/api/entry/${id}/song/${n}/import`, { method: 'POST', body: fd }),
  replaceModel: (id: number, sec: number, fd: FormData) =>
    j<ReplaceResult & { model: { triangles: number; textures: number; notes: string[] } }>(`/api/entry/${id}/model/${sec}/replace`, { method: 'POST', body: fd }),
  animation: (bank: string) => j<{ why: string | null; entry: number; copies: number[]; used: string[]; waits: string | null; characters: string[]; other_rate: { hz: number; other: number } | null; size: number; largest: number | null }>(`/api/entry/${bank.split(':')[0]}/animation/${bank.split(':')[1] ?? 0}`),
  replaceAnimation: (id: number, sec: number, fd: FormData) =>
    j<ReplaceResult & { animation: { entry: number; name: string; bones: number; length: number; notes: string[] } }>(`/api/entry/${id}/model/${sec}/animation`, { method: 'POST', body: fd }),
  animationsIn: (fd: FormData) => j<{ animations: { name: string; frames: number }[] }>('/api/animations', { method: 'POST', body: fd }),
  addAnimation: (id: number, sec: number, fd: FormData) => j<Changed>(`/api/entry/${id}/model/${sec}/animation/add`, { method: 'POST', body: fd }),
  addSong: (id: number, n: number, fd: FormData) => j<Changed>(`/api/entry/${id}/song/${n}/add`, { method: 'POST', body: fd }),
  replaceCollision: (id: number, fd: FormData) =>
    j<ReplaceResult & { collision: { surfaces: Record<string, number>; notes: string[] } }>(`/api/entry/${id}/collision/replace`, { method: 'POST', body: fd }),
  movie: (id: number) => j<MovieInfo>(`/api/entry/${id}/movie`),
  prepareMovie: (id: number) => j<{ ready?: boolean; job?: string }>(`/api/entry/${id}/movie/prepare`, { method: 'POST' }),
  exportMovie: (id: number) => j<{ written: string[]; dest: string }>(`/api/entry/${id}/movie/export`),
  saveMovieMp4: (id: number) => j<{ job: string }>(`/api/entry/${id}/movie/mp4`, { method: 'POST' }),
  characters: () => j<{ slots: SlotInfo[]; editable: boolean }>('/api/characters'),
  cloneCharacter: (source: number, target: number, copy: boolean) => j<CloneResult>(`/api/characters/clone?source=${source}&target=${target}&copy=${copy ? 1 : 0}`, { method: 'POST' }),
  restoreCharacter: (target: number) => j<{ ok: boolean }>(`/api/characters/restore?target=${target}`, { method: 'POST' }),
  addedState: () => j<{ can: boolean; problems: string[] }>('/api/added'),
  added: (id: number) => j<AddedFile>(`/api/added/${id}`),
  addFile: (fd: FormData) => j<Changed>('/api/added', { method: 'POST', body: fd }),
  copyFile: (of: number, name: string) => j<Changed>('/api/added/copy', { method: 'POST', body: JSON.stringify({ of, name }) }),
  refreshAdded: () => j<Changed>('/api/added/refresh', { method: 'POST' }),
  renameAdded: (id: number, name: string) => j<Changed>(`/api/added/${id}/rename`, { method: 'POST', body: JSON.stringify({ name }) }),
  restorePicture: (id: number, n: number) => j<Changed>(`/api/added/${id}/pictures/${n}/restore`, { method: 'POST' }),
  addSound: (id: number, fd: FormData) => j<Changed>(`/api/added/${id}/sounds`, { method: 'POST', body: fd }),
  removeSound: (id: number, n: number) => j<Changed>(`/api/added/${id}/sounds/${n}/remove`, { method: 'POST' }),
  removeAdded: (id: number) => j<Changed>(`/api/added/${id}/remove`, { method: 'POST' }),
  restoreEntry: (id: number) => j<{ ok: boolean }>(`/api/entry/${id}/restore`, { method: 'POST' }),
  roster: () => j<{ characters: RosterEntry[] }>('/api/roster'),
  character: (id: number) => j<RosterDetail>('/api/roster/' + id),
  exportCharacter: (id: number, what: string) => j<{ written: string[]; dest: string }>(`/api/roster/${id}/export?what=${what}`),
  update: (check = false, force = false) => j<UpdateInfo>(`/api/update?${check ? 'check=1' : ''}${force ? '&force=1' : ''}`),
  updateSettings: (checkUpdates: boolean) => j<{ check_updates: boolean; repo: string }>(`/api/update/settings?check_updates=${checkUpdates ? 1 : 0}`, { method: 'POST' }),
  installUpdate: () => j<{ job: string }>('/api/update/install', { method: 'POST' }),
  sounds: () => j<{ groups: SoundGroup[] }>('/api/sounds'),
  changedSounds: (id: number) => j<{ changed: number[] }>(`/api/entry/${id}/sounds/changed`),
  replaceSound: (id: number, n: number, fd: FormData) => j<{ ok: boolean; files: number }>(`/api/entry/${id}/audio/${n}/replace`, { method: 'POST', body: fd }),
  restoreSound: (id: number, n: number, stereo: boolean) => j<{ ok: boolean; files: number }>(`/api/entry/${id}/audio/${n}/restore${stereo ? '?stereo=1' : ''}`, { method: 'POST' }),
  stadiums: () => j<{ stadiums: StadiumEntry[] }>('/api/stadiums'),
  stadium: (id: number) => j<StadiumDetail>('/api/stadiums/' + id),
}

export const urls = {
  tex: (id: number, n: number) => `/api/entry/${id}/tex/${n}.png?d=2`,  // d = decoder version, busts the browser cache
  thumb: (id: number) => `/api/thumb/${id}.png?d=2`,
  audio: (id: number, n: number) => `/api/entry/${id}/audio/${n}.wav`,
  audioDownload: (id: number, n: number) => `/api/entry/${id}/audio/${n}.wav?download=1`,
  audioStereo: (id: number, n: number, download = false) => `/api/entry/${id}/audio/${n}/stereo.wav${download ? '?download=1' : ''}`,
  midi: (id: number, n: number) => `/api/entry/${id}/song/${n}.mid`,
  songKit: (id: number, n: number) => `/api/entry/${id}/song/${n}/kit.zip`,
  instrument: (id: number, n: number, drums: boolean) => `/api/entry/${id}/instrument/${n}.wav${drums ? '?drums=1' : ''}`,
  songWav: (id: number, n: number) => `/api/entry/${id}/song/${n}.wav`,
  songMix: (id: number, ns: number[], loops = 1) => `/api/entry/${id}/song/mix.wav?songs=${ns.join(',')}&loops=${loops}`,
  movieFrame: (id: number, n: number) => `/api/entry/${id}/movie/frame/${n}.jpg`,
  movieAudio: (id: number) => `/api/entry/${id}/movie/audio.wav`,
  glb: (id: number, sec: number, anim?: string, parts?: string, variant?: number, pose?: number) => `/api/entry/${id}/model/${sec}.glb?anim=${encodeURIComponent(anim ?? '')}&parts=${parts ?? ''}${variant !== undefined ? '&variant=' + variant : ''}${pose !== undefined ? '&pose=' + pose : ''}`,
  scene: (id: number) => `/api/entry/${id}/model/all.glb`,
  sceneDae: (id: number) => `/api/entry/${id}/model/all.dae`,
  sceneDaeZip: (id: number) => `/api/entry/${id}/model/all.dae.zip`,
  dae: (id: number, sec: number, anim?: string, parts?: string, variant?: number, pose?: number) => `/api/entry/${id}/model/${sec}.dae?anim=${encodeURIComponent(anim ?? '')}&parts=${parts ?? ''}${variant !== undefined ? '&variant=' + variant : ''}${pose !== undefined ? '&pose=' + pose : ''}`,
  soundfont: (id: number) => `/api/entry/${id}/soundfont.sf2`,
  collision: (id: number) => `/api/entry/${id}/collision.json`,
  collisionGlb: (id: number) => `/api/entry/${id}/collision.glb`,
  // a .dae names its textures by file name, so the download has to be the zip
  daeZip: (id: number, sec: number, anim?: string, parts?: string, variant?: number, pose?: number) => `/api/entry/${id}/model/${sec}.dae.zip?anim=${encodeURIComponent(anim ?? '')}&parts=${parts ?? ''}${variant !== undefined ? '&variant=' + variant : ''}${pose !== undefined ? '&pose=' + pose : ''}`,
  obj: (id: number, sec: number, pose?: number) => `/api/entry/${id}/model/${sec}.obj${pose !== undefined ? '?pose=' + pose : ''}`,
  data: (id: number) => `/api/entry/${id}/data`,
  textTxt: (id: number) => `/api/entry/${id}/text.txt?download=1`,
  textPng: (id: number, n: number, style = 0) => `/api/entry/${id}/text/${n}.png?style=${style}`,
  textPreview: (id: number, n: number, text: string, style: number) =>
    `/api/entry/${id}/text/${n}/preview.png?style=${style}&text=${encodeURIComponent(text)}`,
  texturesZip: (id: number, dolphin = true) => `/api/entry/${id}/textures.zip${dolphin ? '' : '?plain=1'}`,
  raw: (id: number) => `/api/entry/${id}/raw`,
}

// Native file dialogs: the desktop app answers these routes with the picked path (null when cancelled).
type Native = { pick_iso(): Promise<string | null>; pick_folder(): Promise<string | null>; pick_audio(): Promise<string | null>; pick_emulator(): Promise<string | null>; save_iso(): Promise<string | null> }
const pick = (what: string) => async () => (await j<{ path: string | null }>('/api/native/' + what, { method: 'POST' })).path
const nativeApi: Native = { pick_iso: pick('pick_iso'), pick_folder: pick('pick_folder'), pick_audio: pick('pick_audio'), pick_emulator: pick('pick_emulator'), save_iso: pick('save_iso') }
export const native = (): Native | null => nativeApi

// Files dropped on the window: the app sends their paths as an `mssb-drop` event
// (the page itself never sees a dropped file's path). Returns the unsubscribe.
// `over` hears whether files are being dragged over the window, for the drop zone's highlight.
export function onDropPaths(f: (paths: string[]) => void, over?: (on: boolean) => void): () => void {
  const h = (e: Event) => { over?.(false); f((e as CustomEvent<string[]>).detail) }
  const on = () => over?.(true), off = () => over?.(false)
  window.addEventListener('mssb-drop', h)
  window.addEventListener('mssb-dragover', on)
  window.addEventListener('mssb-dragleave', off)
  return () => {
    window.removeEventListener('mssb-drop', h)
    window.removeEventListener('mssb-dragover', on)
    window.removeEventListener('mssb-dragleave', off)
  }
}

/** A line of the public decompilation, pinned to the commit the editor's list was made from. */
export const sourceUrl = (commit: string | null, file: string, line?: number | null) =>
  `https://github.com/ProjectRio/mssb-dtk/blob/${commit || 'main'}/${file}${line ? '#L' + line : ''}`

export const kb = (n: number) => n >= 1048576 ? (n / 1048576).toFixed(1) + ' MB' : n >= 1024 ? (n / 1024).toFixed(1) + ' KB' : n + ' B'
export const hex = (n: number, w = 8) => '0x' + n.toString(16).padStart(w, '0')

export const KIND_LABEL: Record<string, string> = {
  container: 'asset pack', textures: 'textures', anim: 'animation', hvqm4: 'movie', adgc: 'sound bank',
  'dsp-adpcm': 'sound', 'dtk-adpcm': 'music', musyx: 'sound effects', songs: 'sequenced music', text: 'text', roster: 'game data', geopalette: 'model', unknown: 'data', rel: 'code module',
}

export let catalogNames: Record<string, string> = {}
export function setCatalogNames(n: Record<string, string>) { catalogNames = n }
export function friendlyName(e: EntrySummary): string {
  if (e.archive === 'added') return e.name
  // the decomp's file names say what these are better than the names left inside the files
  const p = /^(prop|text|hand|movie)\/(?:.*\/)?([^/]+)\.dat$/.exec(e.path)
  if (p) {
    const words = p[2].replace(/_/g, ' ').replace(/([a-z])(\d+)$/, '$1 $2')
    const name = words[0].toUpperCase() + words.slice(1)
    if (p[1] === 'hand') return `${name.replace(/ [a-z]/g, m => m.toUpperCase())} hands` + (e.path.includes('debug') ? ' (debug viewer)' : '')
    return e.path.includes('/skin_test/') ? `${name} (skin test)` : name
  }
  // some notes run on in brackets; the file's page shows them whole
  const n = catalogNames[String(e.id)] || e.known
  if (n) return n.length > 45 ? n.replace(/ \(.*$/, '') : n
  if (e.label) return e.label.replace(/\.(gpc|tpl)$/, '')
  return `${KIND_LABEL[e.kind] ?? e.kind} #${e.id}`
}

export async function pollJob(id: string, fetcher: (id: string) => Promise<Job>, onProgress: (j: Job) => void): Promise<Job> {
  for (;;) {
    const jb = await fetcher(id)
    onProgress(jb)
    if (jb.state !== 'running') return jb
    await new Promise(r => setTimeout(r, 400))
  }
}
