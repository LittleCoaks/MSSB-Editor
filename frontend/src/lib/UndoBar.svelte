<script lang="ts">
  // Undo and Redo of the saved edits of this session, with Ctrl+Z and Ctrl+Y.
  import { api, type Done } from './api'
  import { app } from './state.svelte'
  import { router, go } from './router.svelte'
  import { ask, unsavedCount } from './unsaved.svelte'

  let busy = $state(false)
  let msg = $state('')
  let bad = $state(false)
  let timer: ReturnType<typeof setTimeout> | undefined

  // "Replace texture 3 in" and the name the pages use for the file
  function words(x: Done): string {
    const e = x.entry === null ? null : app.entries.get(x.entry)
    return `${x.what} ${e ? app.nameOf(e) : x.name}`.trim()
  }
  const unsaved = $derived(unsavedCount() > 0)
  const WAIT = 'Save or cancel your unsaved edits first.'
  const title = (word: string, keys: string, x: Done | null) =>
    !x ? `Nothing to ${word.toLowerCase()}` : unsaved ? WAIT : `${word}: ${words(x)} (${keys})`

  function say(text: string, isBad: boolean) {
    clearTimeout(timer)
    msg = text; bad = isBad
    if (!isBad) timer = setTimeout(() => (msg = ''), 6000)
  }

  async function run(redo: boolean) {
    const x = redo ? app.undo.redo : app.undo.undo
    if (!x || busy) return
    if (unsaved) { say(WAIT, false); return }
    const what = words(x)
    busy = true
    let failed = ''
    try { await (redo ? api.redo() : api.undo()) } catch (e: any) { failed = e.message }
    try {
      // also after a failure: several edits in one step can be partly undone
      await app.undone()
      // the page of a file that is gone now
      if (router.page === 'file' && router.id && !app.entries.has(+router.id)) go('files', 'added')
    } catch (e: any) { failed ||= e.message }
    busy = false
    say(failed ? `Could not ${redo ? 'redo' : 'undo'} “${what}”: ${failed}` : `${redo ? 'Done again' : 'Undone'}: ${what}`, !!failed)
  }

  // in a text field these keys belong to the text
  const TEXT = 'textarea, [contenteditable], input:not([type=checkbox], [type=radio], [type=range], [type=file], [type=button])'
  function key(e: KeyboardEvent) {
    if (!(e.ctrlKey || e.metaKey) || e.altKey || ask.open) return
    const k = e.key.toLowerCase()
    const redo = k === 'y' || (k === 'z' && e.shiftKey)
    if (!redo && k !== 'z') return
    if ((e.target as HTMLElement).closest?.(TEXT)) return
    e.preventDefault()
    if (!e.repeat) run(redo)
  }
</script>

<svelte:window onkeydown={key} />

{#if app.canEdit}
  <button onclick={() => run(false)} disabled={busy || unsaved || !app.undo.undo} title={title('Undo', 'Ctrl+Z', app.undo.undo)}>Undo</button>
  <button onclick={() => run(true)} disabled={busy || unsaved || !app.undo.redo} title={title('Redo', 'Ctrl+Y', app.undo.redo)}>Redo</button>
{/if}
{#if msg}
  <div class="msg" class:warn={bad} role="status">
    <span>{msg}</span>
    <button class="close" onclick={() => (msg = '')} title="hide this message" aria-label="hide this message">✕</button>
  </div>
{/if}

<style>
  .msg { position: fixed; z-index: 40; bottom: 16px; right: 16px; max-width: 420px; display: flex; align-items: center; gap: 10px; padding: 8px 12px; background: var(--panel2); border: 1px solid var(--line); border-radius: var(--radius); box-shadow: 0 4px 14px rgb(0 0 0 / .35); }
  .msg.warn { border-color: var(--warn); }
  .close { background: none; border: none; padding: 0 2px; }
</style>
