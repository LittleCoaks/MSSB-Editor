// Where the user is, kept in the address (#/characters/3) so Back and Forward work.
import { mayGo, type Question } from './unsaved.svelte'
export type PageId = 'home' | 'characters' | 'stadiums' | 'objects' | 'pictures' | 'music' | 'sounds' | 'text'
  | 'movies' | 'values' | 'files' | 'file' | 'changes' | 'settings'
export const PAGES: PageId[] = ['home', 'characters', 'stadiums', 'objects', 'pictures', 'music', 'sounds', 'text',
  'movies', 'values', 'files', 'file', 'changes', 'settings']

function parse(): { page: PageId; id: string; tab: string } {
  const [path, tab = ''] = location.hash.replace(/^#\/?/, '').split('?')
  const cut = path.indexOf('/')
  const page = (cut < 0 ? path : path.slice(0, cut)) as PageId
  let id = cut < 0 ? '' : path.slice(cut + 1)
  try { id = decodeURIComponent(id) } catch { /* a stray % typed by hand: use it as it is */ }
  return PAGES.includes(page) ? { page, id, tab } : { page: 'home', id: '', tab: '' }
}

class Router {
  page = $state<PageId>('home')
  id = $state('')    // what is open on the page: a character's number, a file's id, a table's key, a folder
  tab = $state('')   // the part of the page that is open
  // Which step of the history the page shows. Each step carries its number, so a change that
  // is held can be taken back by going as many steps the other way.
  private at = 0
  private undoing = false
  constructor() {
    this.at = history.state?.step ?? 0
    history.replaceState({ step: this.at }, '')
    this.read()
    window.addEventListener('hashchange', () => this.moved())
  }
  /** The address changed: a link, Back, Forward or a typed address. Unsaved edits ask first. */
  private async moved() {
    if (this.undoing) { this.undoing = false; return }
    // a step without a number is a new one
    const step: number = history.state?.step ?? this.at + 1
    history.replaceState({ step }, '')
    if (step === this.at) return
    if (await mayGo()) {
      // the address can have changed again while the question was open
      this.at = history.state?.step ?? step
      this.read()
    } else if (history.state?.step === step) {
      this.undoing = true
      history.go(this.at - step)
    }
  }
  private read() { const r = parse(); this.page = r.page; this.id = r.id; this.tab = r.tab }
}
export const router = new Router()

/** The address of a page, for a plain <a href>. */
export const to = (page: PageId, id: string | number = '', tab = '') =>
  '#/' + page + (id === '' ? '' : '/' + String(id).split('/').map(encodeURIComponent).join('/')) + (tab ? '?' + tab : '')
export const go = (page: PageId, id: string | number = '', tab = '') => { location.hash = to(page, id, tab) }
/** Changes the open part without adding a step to Back. False when the user stays, because edits would be lost. */
export async function setTab(tab: string): Promise<boolean> {
  if (tab !== router.tab && !(await mayGo(LEAVE_TAB))) return false
  history.replaceState(history.state, '', to(router.page, router.id, tab))
  router.tab = tab
  return true
}
const LEAVE_TAB: Question = { title: 'Leave this part?', save: 'Save', other: 'Throw away', discard: true }
