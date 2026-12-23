<script lang="ts">
  // The strings of a text table: decoded with the control words as tags, or
  // drawn with the game's own font pages; plus a search across every table.
  // Edited strings are drafts until they are saved, all in one write.
  import { api, urls, type TextSize, type TextString } from './api'
  import { app } from './state.svelte'
  import { to } from './router.svelte'
  import { register } from './unsaved.svelte'
  import { onMount, tick } from 'svelte'

  // find: what to look for when the page opens, such as a string's number
  let { entry, find = '' }: { entry: number; find?: string } = $props()
  let strings = $state<TextString[] | null>(null)
  let hasFont = $state(false)
  let err = $state('')
  let colours = $state<string[]>([])
  let filter = $state(find)
  let showEmpty = $state(false)
  let drawn = $state(true)
  let style = $state(0)
  let everywhere = $state(false)
  let hits = $state<{ entry: number; n: number; text: string }[] | null>(null)
  let searching = $state(false)

  interface Draft { text: string; copies: boolean; size: TextSize | null; was: TextSize | null; png: string; bad: string }
  let edit = $state<string[]>([])          // each string as text to edit
  let locked = $state<number[]>([])
  let whyNot = $state<string | null>(null)
  let japanese = $state(false)
  let drafts = $state<Record<number, Draft>>({})
  let busy = $state(false)
  let saveErr = $state('')

  async function load(cur: number) {
    try {
      const r = await api.text(cur)
      if (cur !== entry) return
      strings = r.strings; hasFont = r.font; colours = r.colours
      edit = r.edit; locked = r.locked; whyNot = r.why_not; japanese = r.japanese
      if (!r.font) drawn = false
    } catch (e: any) { if (cur === entry) err = e.message }
  }
  $effect(() => {
    const cur = entry
    void app.version   // Restore changes the strings too
    err = ''; drafts = {}; saveErr = ''
    load(cur)
  })

  const canEdit = $derived(app.canEditFile(entry) && whyNot === null)
  /** The other strings of this file with the same text: most of the records come in pairs. */
  const copiesOf = (n: number) => edit[n] ? edit.flatMap((t, i) => i !== n && t === edit[n] ? [i] : []) : []
  const list = (ns: number[]) => ns.length > 6 ? ns.slice(0, 6).join(', ') + ` and ${ns.length - 6} more` : ns.join(', ')

  function open(n: number) {
    drafts[n] = { text: edit[n], copies: true, size: null, was: null, png: '', bad: '' }
    check(n)
    tick().then(() => document.querySelector<HTMLTextAreaElement>(`textarea[aria-label="String ${n}"]`)?.focus())
  }
  function close(n: number) { clearTimeout(timers[n]); delete drafts[n] }

  // asks how the draft would look once typing pauses; an answer to older text is dropped
  const timers: Record<number, ReturnType<typeof setTimeout>> = {}
  function typed(n: number) { clearTimeout(timers[n]); timers[n] = setTimeout(() => check(n), 200) }
  async function check(n: number) {
    const d = drafts[n]
    if (!d) return
    const text = d.text, cur = entry, st = style
    const current = () => cur === entry && drafts[n] === d && d.text === text && st === style
    try {
      const r = await api.textPreview(cur, n, text, st)
      if (!current()) return
      d.size = r.size; d.was = r.was; d.bad = ''
      d.png = r.size && r.size.width > 0 ? urls.textPreview(cur, n, text, st) : ''
    } catch (e: any) { if (current()) { d.bad = e.message; d.png = '' } }
  }
  function restyle() { for (const n of Object.keys(drafts)) check(+n) }

  // what a string can hold besides letters, by the tag that writes it
  const TAGS: [string, string[]][] = [
    ['Buttons', ['A', 'B', 'X', 'Y', 'L', 'R', 'Z', 'stick', 'note']],
    ['Colours', ['pink', 'gold', 'red', 'green', 'blue', 'dark red', 'teal', 'indigo', 'black', '/colour']],
    ['Font', ['large', '/large', 'grid font', 'prop font', 'wide space', 'lt']],
    ['Filled in by the game', ['value 1', 'value 2', 'value 3', 'value 4', 'string 1', 'string 2', 'string 3', 'string 4']],
  ]
  const TAG_NAMES: Record<string, string> = { '/colour': 'back to the usual colour', '/large': 'back to the usual size', 'grid font': 'narrow font', 'prop font': 'wide font', lt: 'the sign <' }
  // the Japanese release has no font switches, and writes the wide space as a character
  const tags = $derived(japanese ? TAGS.map(([name, all]): [string, string[]] => [name, all.filter(t => !['grid font', 'prop font', 'wide space'].includes(t))]) : TAGS)
  function insert(n: number, sel: HTMLSelectElement) {
    const box = sel.closest('.editor')?.querySelector('textarea')
    const d = drafts[n]
    if (!box || !d || !sel.value) return
    const at = box.selectionStart, tag = `<${sel.value}>`
    d.text = d.text.slice(0, at) + tag + d.text.slice(box.selectionEnd)
    sel.value = ''
    typed(n)
    requestAnimationFrame(() => { box.focus(); box.setSelectionRange(at + tag.length, at + tag.length) })
  }

  const changed = $derived(Object.keys(drafts).map(Number).filter(n => drafts[n].text !== edit[n]))
  const bad = $derived(changed.filter(n => drafts[n].bad).length)
  // true when the edits are saved (or there are none); false keeps them and shows why
  async function save(): Promise<boolean> {
    if (busy) return false
    if (bad) { saveErr = `${bad} ${bad === 1 ? 'edit' : 'edits'} can't be saved.`; return false }
    if (!changed.length) return true
    busy = true; saveErr = ''
    try {
      const out: Record<number, string> = {}
      for (const n of changed) if (drafts[n].copies) for (const i of copiesOf(n)) out[i] = drafts[n].text
      for (const n of changed) out[n] = drafts[n].text   // a string's own edit wins over a copy's
      await api.saveText(entry, out)
      await app.edited()
      return true
    } catch (e: any) { saveErr = e.message; return false } finally { busy = false }
  }
  onMount(() => register({ count: () => changed.length, save, discard: () => { drafts = {} } }))
  $effect(() => {
    const q = filter.trim()
    if (!everywhere || q.length < 2) { hits = null; return }
    searching = true
    const t = setTimeout(() => api.textSearch(q).then(r => { if (filter.trim() === q) { hits = r.matches; searching = false } })
      .catch((e: any) => { if (filter.trim() === q) { err = e.message; searching = false } }), 250)
    return () => clearTimeout(t)
  })
  const shown = $derived.by(() => {
    if (!strings) return []
    const f = filter.toLowerCase()
    return strings.filter(s => (showEmpty || s.codes > 0 || s.n in drafts) && (!f || s.text.toLowerCase().includes(f) || String(s.n) === f))
  })
  const dup = $derived.by(() => {
    if (!strings || strings.length < 4) return false
    let same = 0, pairs = 0
    for (let i = 0; i + 1 < strings.length; i += 2) { pairs++; if (strings[i].text === strings[i + 1].text) same++ }
    return same > pairs * 0.8
  })
  // strings that put no pixels on screen (a lone font switch, or nothing) show their tags instead of an empty image
  const drawable = (s: TextString) => s.tokens.some(([k, t]) => (k === 't' && t.trim() !== '') || k === 'g' || (k === 'c' && ['stick', 'A', 'B', 'X', 'Y', 'R', 'L', 'Z', 'note'].includes(t)) || t.startsWith('value'))
  const tagColour = (t: string) => { const i = ['', 'pink', 'gold', 'red', 'green', 'blue', 'dark red', 'teal', 'indigo', 'black'].indexOf(t); return i > 0 && colours[i] ? colours[i] : '' }
</script>

{#if err}<p class="warn">{err}</p>{/if}
{#if !strings}
  {#if !err}<div class="dim">loading…</div>{/if}
{:else}
  <div class="row" style="margin-bottom:8px;flex-wrap:wrap">
    <input type="search" placeholder="find text or #" bind:value={filter} style="width:220px">
    <label class="dim" title="search every text table in the game, not only this one"><input type="checkbox" bind:checked={everywhere}> all tables</label>
    <label class="dim"><input type="checkbox" bind:checked={showEmpty}> empty strings</label>
    {#if hasFont}
      <label class="dim"><input type="checkbox" bind:checked={drawn}> as drawn</label>
      {#if drawn}<select bind:value={style} onchange={restyle} title="the font size a menu asks for"><option value={0}>large</option><option value={1}>small</option><option value={2}>small (2)</option><option value={3}>large (3)</option></select>{/if}
    {/if}
    <span class="dim">{shown.length} of {strings.length}</span>
    <span style="flex:1"></span>
    <a class="btn" href={urls.textTxt(entry)}>Download .txt</a>
  </div>
  {#if japanese && canEdit}<p class="dim small">Full-width characters (あ, Ａ, １, ！) are the game's usual letters. Plain ones (A, 1, !) are drawn half as wide. The font has the kana and a limited set of kanji.</p>{/if}
  {#if whyNot && app.canEdit}<p class="dim small">{whyNot}</p>{/if}
  <details class="block small">
    <summary class="dim">Details</summary>
    <p class="dim">Strings are 16-bit words: glyph codes, and control words for line breaks, colours, controller icons, font switches, typing speed, inserted numbers and challenge-mode sound cues, decoded as the game's text engine does (the decomp's DrawText). "As drawn" renders each string with the game's font pages, widths and colour table{dup ? '. Every string appears twice in this table, one copy per text slot' : ''}.</p>
  </details>
  {#if everywhere && filter.trim().length >= 2}
    <h3 style="margin:0 0 6px">Across all tables {#if searching}<span class="dim">searching…</span>{:else if hits}<span class="dim">{hits.length} match{hits.length === 1 ? '' : 'es'}{hits.length >= 200 ? ' (first 200)' : ''}</span>{/if}</h3>
    {#if hits}
      <table class="strings">
        <tbody>
          {#each hits as h}
            <tr><td class="dim n"><a href={to('file', h.entry, 'text:' + h.n)} title="open this table">{h.entry === entry ? 'here' : app.nameOf(app.entries.get(h.entry)!) ?? h.entry}</a> #{h.n}</td><td class="t">{h.text}</td></tr>
          {/each}
        </tbody>
      </table>
    {/if}
  {:else}
    <table class="strings">
      <tbody>
        {#each shown as s (s.n)}
          <tr><td class="dim n">{s.n}</td>
            <td class="t">
              {#if s.n in drafts}
                {@const d = drafts[s.n]}
                {@const copies = copiesOf(s.n)}
                <div class="editor">
                  <textarea rows={Math.min(8, d.text.split('\n').length + 1)} bind:value={d.text} oninput={() => typed(s.n)} disabled={busy} aria-label="String {s.n}" spellcheck="false"></textarea>
                  {#if d.bad}<div class="warn small">{d.bad}</div>
                  {:else if d.png}<img class="drawn" src={d.png} alt="How the game draws it">{/if}
                  {#if !d.bad && d.size && d.was && (d.size.width > d.was.width || d.size.lines > d.was.lines)}
                    <div class="note small">{d.size.lines > d.was.lines ? 'More lines' : 'Wider'} than the original, so it may not fit where the game shows it.</div>
                  {/if}
                  <div class="row">
                    <select onchange={(e) => insert(s.n, e.currentTarget)} disabled={busy} aria-label="Insert">
                      <option value="">Insert…</option>
                      {#each tags as [group, names]}
                        <optgroup label={group}>{#each names as t}<option value={t}>{TAG_NAMES[t] ?? t}</option>{/each}</optgroup>
                      {/each}
                    </select>
                    {#if copies.length}<label class="dim small"><input type="checkbox" bind:checked={d.copies} disabled={busy}> also change the same text in {list(copies)}</label>{/if}
                    <button class="small" onclick={() => close(s.n)} disabled={busy}>Cancel</button>
                  </div>
                </div>
              {:else}
              {#if drawn && drawable(s)}<img class="drawn" loading="lazy" src={urls.textPng(entry, s.n, style) + '&v=' + app.version} alt={s.text} title={s.text}>{/if}
              {#if !drawn || !drawable(s)}{#each s.tokens as [k, t]}{#if k === 't'}{t}{:else}<span class="tag {k}" style={tagColour(t) ? `color:${tagColour(t)}` : ''} title={k === 'g' ? 'a cell of the proportional font, given directly' : k === '?' ? 'a code the text engine has no case for' : 'control word'}>{t}</span>{/if}{/each}{/if}
              {/if}
            </td>
            {#if canEdit}
              <td class="act">
                {#if locked.includes(s.n)}<span class="dim small" title="The text engine reads its own numbers from this string">not text</span>
                {:else if !(s.n in drafts)}<button class="small" onclick={() => open(s.n)} disabled={busy}>Edit</button>{/if}
              </td>
            {/if}
          </tr>
        {/each}
      </tbody>
    </table>
  {/if}
  {#if changed.length}
    <div class="savebar">
      <span>{changed.length} {changed.length === 1 ? 'edit' : 'edits'} not saved</span>
      {#if bad}<span class="warn">{bad} can't be saved</span>{/if}
      <button class="primary" onclick={save} disabled={busy || bad > 0}>{busy ? 'Saving…' : 'Save'}</button>
      <button onclick={() => (drafts = {})} disabled={busy}>Cancel all</button>
    </div>
  {/if}
  {#if saveErr}<p class="warn small">{saveErr}</p>{/if}
{/if}

<style>
  .strings .act { width: 1%; white-space: nowrap; text-align: right; }
  .editor { display: grid; gap: 6px; }
  .editor textarea { width: 100%; font: inherit; resize: vertical; background: var(--bg); color: var(--fg); border: 1px solid var(--line); border-radius: 4px; padding: 4px 6px; }
  .editor .row { flex-wrap: wrap; }
  .note { color: var(--dim); }
  button.small { padding: 1px 7px; font-size: 11px; }
  .small { font-size: 12px; }
  .savebar { position: sticky; bottom: 0; display: flex; gap: 10px; align-items: center; flex-wrap: wrap; margin-top: 12px; padding: 10px 12px; background: var(--panel2); border: 1px solid var(--line); border-radius: 6px; }
  .strings { border-collapse: collapse; width: 100%; }
  .strings td { padding: 3px 6px; border-bottom: 1px solid var(--line); vertical-align: top; }
  .strings .n { width: 60px; text-align: right; font-variant-numeric: tabular-nums; white-space: nowrap; }
  .strings .t { white-space: pre-wrap; }
  .drawn { display: block; image-rendering: pixelated; max-width: 100%; background: #2d5a2d; padding: 2px 4px; border-radius: 3px; }
  .tag { display: inline-block; font-size: 10px; padding: 0 4px; margin: 0 1px; border-radius: 3px; background: var(--panel); color: var(--dim); border: 1px solid var(--line); vertical-align: middle; }
  .tag.g { color: #d8b45a; }
  .tag.\? { color: #e07070; }
</style>
