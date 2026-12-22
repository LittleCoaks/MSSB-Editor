// Where the user is, kept in the address (#/characters/3) so Back and Forward work.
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
  constructor() {
    this.read()
    window.addEventListener('hashchange', () => this.read())
  }
  private read() { const r = parse(); this.page = r.page; this.id = r.id; this.tab = r.tab }
}
export const router = new Router()

/** The address of a page, for a plain <a href>. */
export const to = (page: PageId, id: string | number = '', tab = '') =>
  '#/' + page + (id === '' ? '' : '/' + String(id).split('/').map(encodeURIComponent).join('/')) + (tab ? '?' + tab : '')
export const go = (page: PageId, id: string | number = '', tab = '') => { location.hash = to(page, id, tab) }
/** Changes the open part without adding a step to Back. */
export const setTab = (tab: string) => { history.replaceState(null, '', to(router.page, router.id, tab)); router.tab = tab }
