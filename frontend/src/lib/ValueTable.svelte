<script lang="ts">
  // One table of the game's numbers or strings: a grid, or one row as a list (`only`).
  // Edits are kept as text until Save, so a half-typed number is not sent.
  import { api, type Cell, type TableData } from './api'
  import { app } from './state.svelte'
  import { to } from './router.svelte'
  import { register } from './unsaved.svelte'
  import { onMount } from 'svelte'

  let { key_, only, compact = false }: { key_: string; only?: number; compact?: boolean } = $props()

  let d = $state<TableData | null>(null)
  let err = $state('')
  let drafts = $state<Record<number, string>>({})   // flat index -> text the user typed
  let showAll = $state(false)
  let busy = $state(false)
  let filled = $state(-1)   // the cell whose list is filled in: a big table would hold thousands
  let typing = $state<Record<number, boolean>>({})   // cells with a name that take a number instead

  $effect(() => {
    const k = key_
    d = null; err = ''; drafts = {}; typing = {}; showAll = false
    api.table(k).then(r => { if (k === key_) d = r }).catch((e: any) => { if (k === key_) err = e.message })
  })

  // Undo changed something: the values again, with the page left as it is
  let undos = app.undos
  $effect(() => {
    if (app.undos === undos) return
    undos = app.undos
    const k = key_
    api.table(k).then(r => { if (k === key_) d = r }).catch((e: any) => { if (k === key_) err = e.message })
  })

  // a struct can hold numbers and strings side by side
  const isText = (i: number) => typeof d?.original[i] === 'string'
  const anyText = $derived(!!d?.room.length)
  const fmt = (v: Cell) => v === null ? '–' : String(v)
  // Bytes the game stores for a string: one for ASCII and half-width katakana, two for the
  // rest. Only a hint while typing; saving checks it for real.
  const bytes = (s: string) => [...s].reduce((n, c) => n + (c <= '~' || (c >= '｡' && c <= 'ﾟ') ? 1 : 2), 0)
  // the names cell `i` can have; a draft of such a cell is a name or a number
  const list = (i: number) => { const l = d?.choose[i]; return l == null ? null : d!.choices[l] }
  const picked = (i: number, s: string) => list(i)?.find(c => c.name === s)
  const plain = $derived(new Set(d?.plain))
  // the name cell `i` has now
  function named(i: number) {
    if (i in drafts) return picked(i, drafts[i])
    return plain.has(i) ? undefined : list(i)?.find(c => c.value === d!.values[i])
  }
  function pick(i: number, name: string) {
    if (name === '#') { typing[i] = true; drafts[i] = fmt(parse(i, drafts[i] ?? '') ?? d!.values[i]); return }
    delete typing[i]
    drafts[i] = name
  }

  // what the draft of cell `i` means, or null when it can't be saved
  function parse(i: number, s: string): Cell {
    if (isText(i)) return bytes(s) <= (d?.room[i] ?? 0) ? s : null
    const c = picked(i, s)
    if (c) return c.value
    if (s.trim() === '') return null
    const n = Number(s)
    return Number.isFinite(n) ? n : null
  }

  const cols = $derived(d?.cols ?? [])
  const rows = $derived(d?.rows ?? [])
  const limited = $derived(only === undefined && rows.length * cols.length > 400 && !showAll)
  // which rows are drawn, as row numbers
  const rowNums = $derived.by(() => {
    if (only !== undefined) return only < rows.length ? [only] : []
    const n = limited ? Math.min(60, rows.length) : rows.length
    return Array.from({ length: n }, (_, i) => i)
  })

  // A draft counts as an edit only when it differs from the saved value.
  const pending = $derived.by(() => {
    const out: { i: number; n: Cell }[] = []
    if (!d) return out
    for (const [k, s] of Object.entries(drafts)) {
      const i = Number(k), n = parse(i, s)
      if (n !== null && n === d.values[i]) continue
      out.push({ i, n })
    }
    return out
  })
  const bad = $derived(pending.filter(p => p.n === null).length)
  const anyChanged = $derived(!!d && d.values.some((v, i) => v !== d!.original[i]))

  // '' for a plain cell, 'edited' for a changed draft, 'bad' for one that can't be saved
  function mark(i: number): '' | 'edited' | 'bad' {
    if (!d || !(i in drafts)) return ''
    const n = parse(i, drafts[i])
    if (n === null) return 'bad'
    return n === d.values[i] ? '' : 'edited'
  }

  // true when saved (or nothing to save); false keeps the edits and shows why
  async function save(): Promise<boolean> {
    if (!d || !pending.length) return true
    if (bad) { err = `${bad} ${bad === 1 ? 'edit' : 'edits'} can't be saved.`; return false }
    const changes: Record<number, number | string> = {}
    for (const p of pending) changes[p.i] = picked(p.i, drafts[p.i])?.name ?? p.n as number | string
    const k = key_
    busy = true; err = ''
    try {
      const r = await api.saveTable(k, changes)
      // another table can be open by now
      if (k === key_) { d = r; drafts = {}; typing = {} }
      await app.edited()
      return true
    } catch (e: any) { err = e.message; return false } finally { busy = false }
  }

  function cancel() { drafts = {}; typing = {}; err = '' }
  onMount(() => register({ count: () => pending.length, save, discard: () => { drafts = {}; typing = {} } }))

  async function restore() {
    busy = true; err = ''
    try {
      const k = key_
      const r = await api.restoreTable(k)
      if (k === key_) { d = r; drafts = {}; typing = {} }
      await app.edited()
    } catch (e: any) { err = e.message } finally { busy = false }
  }

  function wasText(t: TableData, i: number) {
    const v = t.original[i]
    const name = typeof v === 'number' && list(i)?.find(c => c.value === v)
    return `was ${name ? `${name.label} (${v})` : fmt(v)}`
  }

  function csvCell(s: string) { return /[",\r\n]/.test(s) ? '"' + s.replace(/"/g, '""') + '"' : s }
  function download() {
    const t = d
    if (!t) return
    const lines = [[''].concat(t.cols).map(csvCell).join(',')]
    t.rows.forEach((r, ri) => {
      const vals = t.cols.map((_, c) => { const v = t.values[ri * t.cols.length + c]; return v === null ? '' : String(v) })
      lines.push([r, ...vals].map(csvCell).join(','))
    })
    // a spreadsheet needs the mark to read Japanese text as UTF-8
    const mark = t.room.length ? '\uFEFF' : ''
    const url = URL.createObjectURL(new Blob([mark, lines.join('\r\n') + '\r\n'], { type: 'text/csv' }))
    const a = document.createElement('a')
    a.href = url
    a.download = (t.table.name || 'table').replace(/[^\w.-]+/g, '_') + '.csv'
    a.click()
    setTimeout(() => URL.revokeObjectURL(url), 1000)
  }
</script>

{#snippet number(i: number, v: Cell, m: string)}
  <input type="number" class="num" class:edited={m === 'edited'} class:bad={m === 'bad'}
    value={drafts[i] ?? fmt(v)} oninput={(e) => (drafts[i] = e.currentTarget.value)}
    disabled={busy} aria-invalid={m === 'bad'} title={m === 'bad' ? 'Type a number' : undefined} />
{/snippet}

{#snippet cell(t: TableData, i: number)}
  {@const v = t.values[i]}
  {@const m = mark(i)}
  {#if v === null}
    <span class="dim" title="No value here">–</span>
  {:else if isText(i)}
    {#if t.editable && !t.locked.includes(i)}
      <input type="text" class="text" class:edited={m === 'edited'} class:bad={m === 'bad'} size={Math.min(t.room[i], 64) + 2}
        value={drafts[i] ?? fmt(v)} oninput={(e) => (drafts[i] = e.currentTarget.value)} spellcheck="false"
        disabled={busy} aria-invalid={m === 'bad'} />
      <span class="small" class:warn={m === 'bad'} class:dim={m !== 'bad'} title="Bytes used, and the most this text can have. A Japanese character takes two.">{bytes(drafts[i] ?? fmt(v))} / {t.room[i]}</span>
    {:else}
      <span class="keep">{fmt(v)}</span>
    {/if}
  {:else if list(i)}
    {@const c = typing[i] ? undefined : named(i)}
    {#if !t.editable || t.locked.includes(i)}
      <span class="num" title={c?.name}>{c?.label ?? fmt(v)}</span>
    {:else}
      {#if !c}{@render number(i, v, m)}{/if}
      <select class:edited={c && m === 'edited'} class:more={!c} value={c?.name ?? ''} disabled={busy}
        title={c ? `${c.name} = ${c.value}` : 'Pick a name'} aria-label={c ? undefined : 'Pick a name'}
        onpointerenter={() => (filled = i)} onfocus={() => (filled = i)}
        onchange={(e) => pick(i, e.currentTarget.value)}>
        {#if !c}<option value="" disabled hidden></option>{/if}
        {#if filled === i}
          {#each list(i)! as o (o.name)}<option value={o.name}>{o.label} ({o.value})</option>{/each}
          {#if c}<option value="#">Type a number…</option>{/if}
        {:else if c}
          <option value={c.name}>{c.label} ({c.value})</option>
        {/if}
      </select>
    {/if}
  {:else if t.editable && !t.locked.includes(i)}
    {@render number(i, v, m)}
  {:else}
    <span class="num">{fmt(v)}</span>
  {/if}
  {#if v !== t.original[i]}
    <span class="moved" title={wasText(t, i)}>•</span>
  {/if}
{/snippet}

{#if !d}
  {#if err}<p class="warn small">{err}</p>{:else}<div class="dim">Loading…</div>{/if}
{:else}
  {#if !compact}
    {#if d.help}<p class="dim">{d.help}</p>{/if}
    {#if d.unit}<p class="dim small">Unit: {d.unit}</p>{/if}
  {/if}

  {#if !d.editable && d.why_not}
    <p class="dim small">{d.why_not}{#if !app.canEdit} <a href={to('settings')}>Open settings</a>{/if}</p>
  {/if}

  {#if d.editable && d.shared.length}
    <p class="small">The source writes {d.shared_count === d.values.length ? 'these values' : `${d.shared_count} of these ${d.values.length} values`} once for more than one release. Changing one changes it in the {d.shared.join(' and ')} release{d.shared.length > 1 ? 's' : ''} too.</p>
  {/if}

  {#if !compact || anyChanged}
    <div class="row toolbar">
      {#if !compact}<button onclick={download}>Download CSV</button>{/if}
      {#if anyChanged}<button class="danger" onclick={restore} disabled={busy}>Restore originals</button>{/if}
    </div>
  {/if}

  {#if only !== undefined}
    {#if rowNums.length}
      <div class="one">
        <div class="dim small">{d.rows[only]}</div>
        {#each d.cols as c, k}
          <div class="line"><span class="lab">{c}:</span> {@render cell(d, only * d.cols.length + k)}</div>
        {/each}
      </div>
    {:else}
      <p class="dim">No row {only} in this table.</p>
    {/if}
  {:else}
    <div class="wrap">
      <table class="grid">
        <thead>
          <tr><th class="corner"></th>{#each d.cols as c}<th>{c}</th>{/each}</tr>
        </thead>
        <tbody>
          {#each rowNums as r (r)}
            <tr>
              <th class="rowh">{d.rows[r]}</th>
              {#each d.cols as _, c}
                <td>{@render cell(d, r * d.cols.length + c)}</td>
              {/each}
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
    {#if limited}
      <p class="dim small">Showing the first 60 of {rows.length} rows. <button onclick={() => (showAll = true)}>Show all rows</button></p>
    {/if}
  {/if}

  {#if pending.length}
    <div class="savebar">
      <span>{pending.length} {pending.length === 1 ? 'edit' : 'edits'} not saved</span>
      {#if bad}<span class="warn">{bad} {bad === 1 ? 'cell is' : 'cells are'} {anyText ? 'too long or not a number' : 'not a number'}</span>{/if}
      <button class="primary" onclick={save} disabled={busy || bad > 0}>Save</button>
      <button onclick={cancel} disabled={busy}>Cancel</button>
    </div>
  {/if}
  {#if err}<p class="warn small">{err}</p>{/if}
{/if}

<style>
  .toolbar { margin-bottom: 10px; }
  .wrap { overflow: auto; max-width: 100%; }
  .grid { font-size: 13px; }
  .grid th, .grid td { padding: 3px 8px; white-space: nowrap; font-variant-numeric: tabular-nums; }
  .grid thead th { position: sticky; top: 0; background: var(--bg); z-index: 1; }
  .grid .corner { position: sticky; left: 0; z-index: 2; background: var(--bg); }
  .grid .rowh { position: sticky; left: 0; background: var(--bg); color: var(--fg); font-weight: normal; text-align: left; z-index: 1; }
  .num { width: 84px; text-align: right; font: inherit; font-variant-numeric: tabular-nums; }
  input.text { font: inherit; }
  select { font: inherit; max-width: 260px; }
  select.more { width: 22px; padding: 2px 0; }
  select.edited { background: var(--sel); border-color: var(--acc); }
  .keep { white-space: pre; }
  input.num, input.text { background: var(--bg); color: var(--fg); border: 1px solid var(--line); border-radius: 4px; padding: 2px 4px; }
  input.edited { background: var(--sel); border-color: var(--acc); }
  input.bad { border-color: var(--warn); background: #3a2226; }
  .moved { color: var(--amber); margin-left: 4px; cursor: help; }
  .one { display: grid; gap: 4px; max-width: 420px; }
  .line { display: flex; align-items: center; gap: 8px; }
  .lab { color: var(--dim); min-width: 160px; }
  .savebar { position: sticky; bottom: 0; z-index: 3; display: flex; gap: 10px; align-items: center; flex-wrap: wrap; margin-top: 12px; padding: 10px 12px; background: var(--panel2); border: 1px solid var(--line); border-radius: var(--radius); }
</style>
