// Edits that are not saved yet. Each editor registers while it is on the page,
// so leaving the page, opening another game or closing the window can ask first.

export interface Editor {
  count(): number           // edits not saved yet (typed text counts too)
  save(): Promise<boolean>  // saves them; false when that failed, and the editor shows why
  discard(): void           // throws them away
}

/** The words of the question for one action. `discard`: the other button throws the edits away. */
export interface Question {
  title: string
  save: string
  other: string
  discard: boolean
}

export const LEAVE: Question = { title: 'Leave this page?', save: 'Save', other: 'Throw away', discard: true }
export const CLOSE: Question = { title: 'Close MSSB Editor?', save: 'Save and close', other: 'Throw away', discard: true }
export const OPEN_GAME: Question = { title: 'Open another game?', save: 'Save and open', other: 'Throw away', discard: true }
export const SWITCH_RELEASE: Question = { title: 'Change the release?', save: 'Save and change', other: 'Throw away', discard: true }
export const EXTRACT: Question = { title: 'Extract the game again?', save: 'Save and extract', other: 'Extract without them', discard: false }
export const BUILD: Question = { title: 'Build the game?', save: 'Save and build', other: 'Build without them', discard: false }
export const MAKE_ISO: Question = { title: 'Make an ISO?', save: 'Save and continue', other: 'Continue without them', discard: false }
export const PLAY: Question = { title: 'Play the game?', save: 'Save and play', other: 'Play without them', discard: false }

const editors = new Set<Editor>()
let version = $state(0)   // bumps on each registration, so effects that count edits run again

/** Adds an editor. Returns the function that removes it. */
export function register(e: Editor): () => void {
  editors.add(e)
  version++
  return () => { editors.delete(e); version++ }
}

/** All edits not saved yet, in every editor. Reactive: reading it in an effect tracks the edits. */
export function unsavedCount(): number {
  void version
  let n = 0
  for (const e of editors) n += e.count()
  return n
}

/** The dialog's state. */
export const ask = $state({ open: false, count: 0, q: LEAVE, error: '' })
let answer: ((go: boolean) => void) | null = null

/**
 * Resolves true when the action may go on: nothing is unsaved, the user chose
 * to save (and saving worked), or chose the other button. False when the user
 * stays, or saving failed.
 */
export function mayGo(q: Question = LEAVE): Promise<boolean> {
  const n = unsavedCount()
  if (n === 0) return Promise.resolve(true)
  if (answer) return Promise.resolve(false)   // a question is already open
  ask.count = n
  ask.q = q
  ask.open = true
  return new Promise(res => { answer = res })
}

/** Saves every editor with edits. Stops at the first that fails. */
export async function saveAll(): Promise<boolean> {
  for (const e of [...editors]) {
    if (e.count() > 0 && !(await e.save())) return false
  }
  return true
}

/** Throws away every editor's edits. */
export function discardAll() {
  for (const e of [...editors]) if (e.count() > 0) e.discard()
}

/** Called by the dialog's buttons. `choice`: save, other or stay. */
export async function answerAsk(choice: 'save' | 'other' | 'stay') {
  const a = answer
  if (!a) return
  if (choice === 'stay') { ask.open = false; answer = null; a(false); return }
  if (choice === 'other') {
    if (ask.q.discard) discardAll()
    ask.open = false; answer = null; a(true); return
  }
  ask.error = ''
  const ok = await saveAll()
  ask.open = false; answer = null
  a(ok)
}
