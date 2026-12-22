// The kinds of things the game holds: what the sidebar, Home and search are made of.
import type { EntrySummary } from './api'
import { app } from './state.svelte'
import { to, type PageId } from './router.svelte'
import { characterShot, stadiumShot, type Shot } from './thumb3d'

export interface Place { page: PageId; label: string; about: string }
export const PLACES: Place[] = [
  { page: 'characters', label: 'Characters', about: 'Models, animations, voices and stats' },
  { page: 'stadiums', label: 'Stadiums', about: 'Parks, their props and how the ball bounces' },
  { page: 'objects', label: 'Objects', about: 'Balls, items and other models' },
  { page: 'pictures', label: 'Pictures', about: 'Every texture, menu graphic and portrait' },
  { page: 'music', label: 'Music', about: 'Songs to play, save or replace' },
  { page: 'sounds', label: 'Sounds', about: 'Voices and sound effects' },
  { page: 'text', label: 'Text', about: 'Everything the game writes on screen' },
  { page: 'movies', label: 'Movies', about: 'The intro and other videos' },
  { page: 'values', label: 'Game values', about: 'Speeds, bounces, timing and other numbers' },
]
export const placeOf = (page: PageId) => PLACES.find(p => p.page === page)

const MODELS = new Set(['prop model', 'model', 'character model', 'hand model', 'glove model', 'stadium', 'stadium props'])
/** A model that is not part of a character or a stadium. */
export const isObject = (e: EntrySummary) => MODELS.has(e.category) && !app.ownerOf(e)
/** Data the game never loads. */
export const isUnused = (e: EntrySummary) => e.path.startsWith('unreferenced/') || e.tag === 'mirror' || e.tag === 'leftover' || e.tag.startsWith('proto')
/** Only the developers' debug menu loads it. */
export const isDebug = (e: EntrySummary) => e.refs.length > 0 && e.refs.every(r => r.startsWith('debug:'))
export const hasPictures = (e: EntrySummary) => e.ntex > 0

/** The plain word for what a file is. */
export const kindOf = (e: EntrySummary) => e.archive === 'disc' ? 'music' : (e.category || 'data')

export interface Hit { label: string; what: string; href: string; thumb: number | null; model?: Shot; score: number }
/** Everything whose name matches, best first: things before the files they are made of. */
export function find(query: string, limit = 40): Hit[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean)
  if (!words.length) return []
  const hits: Hit[] = []
  // every word has to be there; a match on the name's start beats one in the middle
  const score = (name: string, more: string, base: number) => {
    const n = name.toLowerCase(), all = n + ' ' + more.toLowerCase()
    if (!words.every(w => all.includes(w))) return 0
    return base + (n === words.join(' ') ? 60 : n.startsWith(words[0]) ? 30 : words.every(w => n.includes(w)) ? 15 : 0)
  }
  const add = (label: string, what: string, href: string, thumb: number | null, s: number, model?: Shot) => { if (s) hits.push({ label, what, href, thumb, model, score: s }) }
  for (const p of PLACES) add(p.label, p.about, to(p.page), null, score(p.label, '', 90))
  for (const c of app.roster) add(c.name, 'Character', to('characters', c.id), c.thumb, score(c.name, c.slots.map(s => s.name).join(' '), 100), characterShot(c))
  for (const s of app.stadiums) add(s.name, 'Stadium', to('stadiums', s.id), s.thumb, score(s.name, 'stadium park', 100), stadiumShot(s))
  for (const t of app.tables) add(t.title ?? t.name, 'Game values', to('values', t.key), null, score(t.title ?? t.name, t.name + ' ' + t.group, t.curated ? 60 : 10))
  const id = /^#?(\d+)$/.exec(query.trim())
  const at = /^0x[0-9a-f]+$/i.test(query.trim()) ? parseInt(query, 16) : null
  for (const e of app.entries.values()) {
    const exact = (id && e.id === +id[1]) || (at !== null && e.offset === at)
    const s = exact ? 200 : score(app.nameOf(e), [e.path, e.label, e.known, kindOf(e), app.ownerOf(e)?.label ?? '', ...e.names, ...e.refs].join(' '), isUnused(e) ? 0.5 : 30)
    add(app.nameOf(e), [kindOf(e), app.ownerOf(e)?.label, e.path.startsWith('aram/') ? 'ARAM copy' : isUnused(e) ? 'unused' : isDebug(e) ? 'debug' : ''].filter(Boolean).join(' \u00b7 '), to('file', e.id), e.ntex ? e.id : null, s)
  }
  return hits.sort((a, b) => b.score - a.score || a.label.localeCompare(b.label)).slice(0, limit)
}
