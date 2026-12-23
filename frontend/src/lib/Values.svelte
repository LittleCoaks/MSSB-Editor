<script lang="ts">
  // The game's numbers: the curated tables, every table by module, and one table at a time.
  import { api, sourceUrl, type TableData, type TableInfo } from './api'
  import { app } from './state.svelte'
  import { router, to } from './router.svelte'
  import ValueTable from './ValueTable.svelte'

  type Info = { version_ok: boolean; commit: string | null; tables: TableInfo[] }
  let info = $state<Info | null>(null)
  let err = $state('')
  let uses = $state<TableData | null>(null)
  // one row per function, however many of its lines read the table
  const users = $derived.by(() => {
    const m = new Map<string, { fn: string; file: string; lines: number[] }>()
    for (const u of uses?.by ?? []) {
      const k = `${u.fn} ${u.file}`
      const x = m.get(k) ?? { fn: u.fn ?? u.file, file: u.file, lines: [] }
      if (!x.lines.includes(u.line)) x.lines.push(u.line)
      m.set(k, x)
    }
    return [...m.values()]
  })

  $effect(() => {
    void app.version   // read again after an edit
    api.tables().then(r => { info = r; err = '' }).catch((e: any) => { err = e.message })
  })

  const MODULES: Record<string, string> = { dol: 'Main program', game: 'Match', menus: 'Menus', debug: 'Debug menu' }
  const MODULE_ORDER = ['dol', 'game', 'menus', 'debug']
  const moduleName = (m: string) => MODULES[m] ?? m
  const rank = (m: string) => { const i = MODULE_ORDER.indexOf(m); return i < 0 ? 99 : i }
  const PER = 300   // rows drawn per group before "Show more"

  const all = $derived(info?.tables ?? [])
  const curated = $derived(all.filter(t => t.curated))
  const curatedGroups = $derived.by(() => {
    const m = new Map<string, TableInfo[]>()
    for (const t of curated) { const list = m.get(t.group); if (list) list.push(t); else m.set(t.group, [t]) }
    return [...m.entries()]
  })

  // text to search for each table, lower case, built once per load
  const haystack = $derived(new Map(all.map(t => [t.key, [t.name, t.title ?? '', t.file ?? '', t.group, t.type === 'char' ? 'text' : t.type].join(' ').toLowerCase()])))
  let q = $state('')
  const words = $derived(q.toLowerCase().split(/\s+/).filter(Boolean))
  const matches = $derived(words.length ? all.filter(t => { const h = haystack.get(t.key) ?? ''; return words.every(w => h.includes(w)) }) : all)
  const byModule = $derived.by(() => {
    const m = new Map<string, TableInfo[]>()
    for (const t of matches) { const list = m.get(t.module); if (list) list.push(t); else m.set(t.module, [t]) }
    return [...m.entries()].sort(([a], [b]) => rank(a) - rank(b) || a.localeCompare(b))
  })
  let open = $state<Record<string, boolean>>({})
  let cap = $state<Record<string, number>>({})

  // the table being looked at, when router.id is a key
  const current = $derived(router.id ? all.find(t => t.key === router.id) ?? null : null)
  const dims = (t: TableInfo) => t.dims.join(' × ')

  $effect(() => {
    const k = router.id
    void app.version
    uses = null
    if (!k) return
    api.table(k).then(r => { if (k === router.id) uses = r }).catch(() => { /* the table page shows the error */ })
  })
</script>

<div class="page">
  {#if !router.id}
    <div class="pagehead">
      <div>
        <h1>Game values</h1>
        <p class="dim">The numbers and short texts the game uses: speeds, bounces, timing, names and more.</p>
      </div>
    </div>
    {#if info && !info.version_ok}<p class="dim">Game values can only be shown for an American or Japanese copy whose code is the original. For a built mod, open its decomp folder.</p>{/if}
    {#if err}<p class="warn">{err}</p>{/if}

    {#if curatedGroups.length}
      <section class="block">
        <h2>Most used</h2>
        {#each curatedGroups as [group, list]}
          <h3>{group}</h3>
          <ul class="plain">
            {#each list as t (t.key)}
              <li><a href={to('values', t.key)}>{t.title ?? t.name}</a>{#if t.help}{' '}<span class="dim small">{t.help}</span>{/if}</li>
            {/each}
          </ul>
        {/each}
      </section>
    {/if}

    <section class="block">
      <h2>All tables in the game</h2>
      <input type="search" placeholder="Filter by name, file, group or type" bind:value={q} />
      <div class="groups">
        {#each byModule as [m, list]}
          <details open={!!open[m]} ontoggle={(e) => (open[m] = e.currentTarget.open)}>
            <summary>{moduleName(m)} <span class="dim">{list.length}</span></summary>
            {#if open[m]}
              <div class="trows">
                {#each list.slice(0, cap[m] ?? PER) as t (t.key)}
                  <a class="trow" href={to('values', t.key)}>
                    <span>{t.title ?? t.name}</span>
                    <span class="dim">{dims(t)}</span>
                    <span class="dim">{t.file ?? ''}</span>
                  </a>
                {/each}
              </div>
              {#if list.length > (cap[m] ?? PER)}
                <button onclick={() => (cap[m] = (cap[m] ?? PER) + PER)}>Show more ({list.length - (cap[m] ?? PER)} left)</button>
              {/if}
            {/if}
          </details>
        {:else}
          <p class="dim">No table matches “{q}”.</p>
        {/each}
      </div>
    </section>
  {:else if info && !current}
    <div class="crumb"><a href={to('values')}>Game values</a></div>
    <h1>Not found</h1>
    <p class="dim">No table with that name. <a href={to('values')}>Back to game values</a></p>
  {:else if current && info}
    {@const t = current}
    <div class="crumb"><a href={to('values')}>Game values</a></div>
    <div class="pagehead">
      <div>
        <h1>{t.title ?? t.name}</h1>
        {#if t.note && !t.curated}<p class="dim">{t.note}</p>{/if}
      </div>
    </div>
    {#if !info.version_ok}<p class="dim">Game values can only be shown for an American or Japanese copy whose code is the original. For a built mod, open its decomp folder.</p>{/if}

    <ValueTable key_={t.key} />

    <section class="block">
      <h2>Used by</h2>
      {#if uses}
        {#if uses.by.length}
          <ul class="plain">
            {#each users as u}
              <li><a href={sourceUrl(info.commit, u.file, u.lines[0])} target="_blank" rel="noopener">{u.fn}</a> <span class="dim small">{u.file}, {u.lines.length === 1 ? 'line' : 'lines'} {u.lines.join(', ')}</span></li>
            {/each}
          </ul>
          {#if uses.by_total > uses.by.length}<p class="dim small">and {uses.by_total - uses.by.length} more places</p>{/if}
        {:else}
          <p class="dim">The public source does not use this table.</p>
        {/if}
      {:else}
        <p class="dim">Loading…</p>
      {/if}
    </section>

    <details class="block">
      <summary>Details</summary>
      <dl class="facts">
        <dt>Name</dt><dd>{t.name}</dd>
        <dt>Module</dt><dd>{moduleName(t.module)}</dd>
        <dt>Address</dt><dd><code>{t.key.split(':')[2] ?? ''}</code></dd>
        <dt>Type</dt><dd>{t.type === 'char' ? 'text' : t.type}</dd>
        <dt>Size</dt><dd>{t.dims.length ? dims(t) : '–'}</dd>
        <dt>Defined in</dt>
        <dd>{#if t.file}<a href={sourceUrl(info.commit, t.file, t.line)} target="_blank" rel="noopener">{t.file}{t.line ? ':' + t.line : ''}</a>{:else}–{/if}</dd>
      </dl>
    </details>
  {/if}
</div>

<style>
  .groups details { border-bottom: 1px solid var(--line); padding: 6px 0; }
  .groups summary { cursor: pointer; padding: 4px 0; }
  .trows { display: grid; margin: 4px 0 8px; }
  .trow { display: grid; grid-template-columns: minmax(200px, 2fr) 90px minmax(140px, 1fr); gap: 12px; padding: 4px 6px; border-radius: 4px; color: var(--fg); }
  .trow:hover { background: var(--panel); text-decoration: none; }
  .plain { list-style: none; padding: 0; margin: 0 0 8px; }
  .plain li { padding: 3px 0; }
  .facts { display: grid; grid-template-columns: max-content 1fr; gap: 6px 16px; margin: 8px 0 0; }
  .facts dt { color: var(--dim); }
  .facts dd { margin: 0; }
  input[type=search] { width: min(420px, 100%); margin-bottom: 10px; }
</style>
