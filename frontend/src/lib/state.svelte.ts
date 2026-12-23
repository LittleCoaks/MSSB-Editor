import { api, friendlyName, setCatalogNames, type SlotInfo, type Catalog, type Done, type EntrySummary, type GameInfo, type RosterEntry, type StadiumEntry, type TableInfo, type UpdateInfo } from './api'
import { to } from './router.svelte'

/** What a file belongs to: a character, a stadium or a kind of thing, with its page. */
export interface Owner { label: string; href: string }

class AppState {
  game = $state<GameInfo | null>(null)
  entries = $state.raw<Map<number, EntrySummary>>(new Map())
  archiveSize = $state(0)   // bytes in ZZZZ.dat, for the archive map
  catalog = $state.raw<Catalog | null>(null)
  roster = $state.raw<RosterEntry[]>([])
  stadiums = $state.raw<StadiumEntry[]>([])
  tables = $state.raw<TableInfo[]>([])
  loading = $state(true)
  error = $state('')
  canAdd = $state(false)                   // files can be added to the open game
  addedProblems = $state<string[]>([])     // what is wrong with files in added/
  modified = $state<number[]>([])          // files that differ from the original, by an edit or a clone
  editedFiles = $state<number[]>([])       // the ones edited, each restored on its own
  clones = $state<SlotInfo[]>([])          // character slots that play as another character
  modifiedTables = $state<string[]>([])    // changed tables of game values
  // goes up after an edit, so images reload; starts at the time, as the browser keeps images from the last run for an hour
  version = $state(Date.now())
  undo = $state.raw<{ undo: Done | null; redo: Done | null }>({ undo: null, redo: null })
  undos = $state(0)                        // goes up after Undo and Redo, so the open page reads its data again
  update = $state<UpdateInfo | null>(null) // version and the last release check
  updateDismissed = $state(false)
  private owners = new Map<number, Owner>()

  async checkUpdates(force = false) {
    try {
      const info = await api.update(false)
      this.update = info
      if (info.check_updates || force) this.update = await api.update(true, force)
    } catch { /* offline: the banner just stays away */ }
  }

  /** Reads the open game again. */
  async refresh() {
    this.loading = true
    this.error = ''
    try {
      this.game = await api.game()
      if (this.game.ok) {
        const [idx, cat, ros, sta, tab, mod] = await Promise.all([api.index(), api.catalog(),
          api.roster().catch(() => ({ characters: [] })), api.stadiums().catch(() => ({ stadiums: [] })),
          api.tables().catch(() => ({ tables: [] as TableInfo[] })), api.modified()])
        if (idx.error) throw new Error(idx.error)
        this.entries = new Map(idx.entries.map(e => [e.id, e]))
        this.archiveSize = idx.archive_size
        this.catalog = cat
        setCatalogNames(cat.names ?? {})
        this.roster = ros.characters
        this.stadiums = sta.stadiums
        this.tables = tab.tables
        this.setModified(mod)
        await Promise.all([this.readAdded(), this.readUndo()])
        this.findOwners()
      } else {
        this.entries = new Map(); this.catalog = null; this.roster = []; this.stadiums = []; this.tables = []
        this.setModified({ ids: [], edited: [], tables: [], clones: [] })
        this.canAdd = false; this.addedProblems = []
        this.undo = { undo: null, redo: null }
      }
    } catch (e: any) {
      this.error = String(e.message ?? e)
    } finally {
      this.loading = false
    }
  }

  /** Runs an edit of one file, which reads the changes again, and says how many others are new in them. */
  async withOthers(id: number, copies: number[], edit: () => Promise<void>): Promise<string> {
    const before = new Set([...this.modified, id, ...copies])
    await edit()
    const n = this.modified.filter(i => !before.has(i)).length
    return n ? ` ${n === 1 ? '1 other file' : `${n} other files`} changed with it: see Changes.` : ''
  }

  /** After an edit: reads what changed without closing the page the user is on. */
  async edited() {
    const [idx, mod] = await Promise.all([api.index(), api.modified(), this.readAdded(), this.readUndo()])
    this.entries = new Map(idx.entries.map(e => [e.id, e]))
    this.setModified(mod)
    this.version++
  }

  /** After a clone is made or undone: files changed hands, so the characters are read again too. */
  async cloned() {
    const [cat, ros] = await Promise.all([api.catalog(), api.roster()])
    this.catalog = cat
    this.roster = ros.characters
    await this.edited()
    this.findOwners()
  }

  /** After Undo or Redo, which can have changed any of these. */
  async undone() {
    await this.cloned()
    this.undos++
  }

  /** Runs several edits that Undo takes back together. */
  async together<T>(what: string, edits: () => Promise<T>): Promise<T> {
    await api.undoJoin(what)
    try { return await edits() } finally { await api.undoEnd().catch(() => { /* the next edit ends it */ }) }
  }

  private async readUndo() {
    this.undo = await api.undoState().catch(() => ({ undo: null, redo: null }))
  }

  private async readAdded() {
    const a = await api.addedState().catch(() => ({ can: false, problems: [] }))
    this.canAdd = a.can
    this.addedProblems = a.problems
  }

  private setModified(m: { ids: number[]; edited: number[]; tables: string[]; clones: SlotInfo[] }) {
    this.modified = m.ids
    this.editedFiles = m.edited
    this.modifiedTables = m.tables
    this.clones = m.clones
  }

  private findOwners() {
    this.owners.clear()
    const character = new Map<string, RosterEntry>()
    for (const c of this.roster) { character.set(c.name, c); for (const s of c.slots) character.set(s.name, c) }
    for (const cat of this.catalog?.categories ?? []) {
      if (cat.id !== 'characters') continue
      for (const g of cat.groups) {
        const c = character.get(g.name)
        if (c) for (const id of g.items) this.owners.set(id, { label: c.name, href: to('characters', c.id) })
      }
    }
    const plain = (s: string) => s.toLowerCase().replace(/['’]/g, '').replace(/[^a-z0-9]+/g, '_')
    const parks = this.stadiums.map(s => ({ s, key: plain(s.name) }))
    for (const e of this.entries.values()) {
      const m = /^stadium\/(?:props\/)?([a-z_]+)/.exec(e.path)
      const p = m && parks.find(x => m[1].startsWith(x.key))
      if (p) this.owners.set(e.id, { label: p.s.name, href: to('stadiums', p.s.id) })
    }
    for (const s of this.stadiums) for (const f of s.files) this.owners.set(f.entry, { label: s.name, href: to('stadiums', s.id) })
  }

  /** The character or stadium a file belongs to, if it has one. */
  ownerOf(e: EntrySummary): Owner | null { return this.owners.get(e.id) ?? null }
  nameOf(e: EntrySummary): string { void this.catalog; return friendlyName(e) }   // the catalog holds most names
  get changes() { return this.editedFiles.length + this.modifiedTables.length + this.clones.length }
  /** Whether files can be replaced in the open game as it is now. */
  get canEdit() { return !!this.game?.edit_ready }
  /** The same for one file: an added copy holds what the disc has. */
  canEditFile(id: number) { return this.canEdit && !['added:copy', 'added:pictures', 'added:built'].includes(this.entries.get(id)?.tag ?? '') }
}

export const app = new AppState()
