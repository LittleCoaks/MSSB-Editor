<script lang="ts">
  // Every texture in the game, one tile per file. Opening a file shows its pictures; ticked pictures
  // can be downloaded together, across files.
  import { app } from './state.svelte'
  import { to } from './router.svelte'
  import { hasPictures, isObject, isUnused } from './places'
  import { api, urls, type EntryDetail, type EntrySummary } from './api'

  type Group = 'all' | 'menus' | 'characters' | 'stadiums' | 'objects'
  const CHIPS: [Group, string][] = [['all', 'All'], ['menus', 'Menus'], ['characters', 'Characters'], ['stadiums', 'Stadiums'], ['objects', 'Objects']]
  const STEP = 120

  let group = $state<Group>('menus')
  let filter = $state('')
  let showUnused = $state(false)
  let shown = $state(STEP)
  let opened = $state<number | null>(null)
  let detail = $state<EntryDetail | null>(null)
  let detailErr = $state('')
  // the ticked pictures across all files, keyed "file:texture"
  let picked = $state.raw(new Map<string, { id: number; n: number }>())
  // files already read, so opening one again is instant
  const cache = new Map<number, EntryDetail>()

  const thumb = (id: number) => urls.thumb(id) + '&v=' + app.version
  const tex = (id: number, n: number) => urls.tex(id, n) + '&v=' + app.version
  const openedEntry = $derived(opened === null ? null : app.entries.get(opened) ?? null)

  const groupOf = (e: EntrySummary): Group => {
    const href = app.ownerOf(e)?.href ?? ''
    if (href.startsWith('#/characters')) return 'characters'
    if (href.startsWith('#/stadiums')) return 'stadiums'
    return isObject(e) ? 'objects' : 'menus'
  }
  const q = $derived(filter.trim().toLowerCase())
  const files = $derived.by(() => {
    const out = [...app.entries.values()].filter(e => hasPictures(e) && (showUnused || !isUnused(e))
      && (group === 'all' || groupOf(e) === group)
      && (!q || [app.nameOf(e), e.path, e.known].some(s => s.toLowerCase().includes(q))))
    return out.sort((a, b) => app.nameOf(a).localeCompare(app.nameOf(b)))
  })
  $effect(() => { group; filter; showUnused; shown = STEP })

  async function open(id: number) {
    if (opened === id) { opened = null; return }
    opened = id
    detailErr = ''
    detail = cache.get(id) ?? null
    if (detail) return
    try {
      const d = await api.entry(id)
      cache.set(id, d)
      if (opened === id) detail = d
    } catch (e: any) {
      if (opened === id) detailErr = e.message
    }
  }

  const key = (id: number, n: number) => id + ':' + n
  const isPicked = (id: number, n: number) => picked.has(key(id, n))
  function toggle(id: number, n: number) {
    const m = new Map(picked)
    if (m.has(key(id, n))) m.delete(key(id, n)); else m.set(key(id, n), { id, n })
    picked = m
  }
  function clear() { picked = new Map() }
  // one browser download per picture; a short pause keeps the browser from blocking them
  async function download() {
    for (const p of picked.values()) {
      const a = document.createElement('a')
      a.href = urls.tex(p.id, p.n)
      a.download = `${p.id}-${p.n}.png`
      document.body.appendChild(a)
      a.click()
      a.remove()
      await new Promise(r => setTimeout(r, 200))
    }
  }
</script>

<div class="page">
  <div class="pagehead">
    <div>
      <h1>Pictures</h1>
      <div class="dim small">Every texture in the game: menus, portraits, and the skins of characters and stadiums.</div>
      {#if app.canAdd}<div class="dim small">To add a picture beside the game's own, for your C code to draw, use <b>Add a file…</b> in <a href={to('files', 'added')}>All files</a>.</div>{/if}
    </div>
    <input type="search" placeholder="Filter pictures…" bind:value={filter}>
  </div>

  <div class="row filters">
    {#each CHIPS as [id, label] (id)}
      <button class="chip" class:on={group === id} onclick={() => (group = id)}>{label}</button>
    {/each}
    <label><input type="checkbox" bind:checked={showUnused}> Show unused</label>
  </div>

  {#if picked.size}
    <div class="selbar row">
      <b>{picked.size} selected</b>
      <button class="primary" onclick={download}>Download</button>
      <button onclick={clear}>Clear</button>
    </div>
  {/if}

  {#if opened !== null && openedEntry}
    <section class="card opened">
      <div class="row">
        <h2>{app.nameOf(openedEntry)}</h2>
        <span class="dim">{openedEntry.ntex} {openedEntry.ntex === 1 ? 'picture' : 'pictures'}</span>
        <a class="small" href={urls.texturesZip(opened, false)} download>Download all as zip</a>
        <a class="small" href={to('file', opened)}>Open file</a>
        <button onclick={() => (opened = null)}>Close</button>
      </div>
      {#if detailErr}
        <div class="warn">{detailErr}</div>
      {:else if !detail}
        <div class="dim">loading…</div>
      {:else if !detail.textures.length}
        <div class="dim">No pictures could be read from this file.</div>
      {:else}
        <div class="shots">
          {#each detail.textures as t (t.n)}
            <label class="shot" class:on={isPicked(detail.id, t.n)}>
              <span class="row small">
                <input type="checkbox" checked={isPicked(detail.id, t.n)} onchange={() => toggle(detail!.id, t.n)}>
                <span class="dim">{t.width}×{t.height}</span>
              </span>
              <span class="img checker"><img src={tex(detail.id, t.n)} alt="" loading="lazy"></span>
            </label>
          {/each}
        </div>
      {/if}
    </section>
  {/if}

  <div class="tiles">
    {#each files.slice(0, shown) as e (e.id)}
      <button class="tile" class:on={opened === e.id} onclick={() => open(e.id)}>
        <span class="pic checker"><img src={thumb(e.id)} alt="" loading="lazy"></span>
        <span class="nm" title={app.nameOf(e)}>{app.nameOf(e)}</span>
        <span class="dim small">{e.ntex} {e.ntex === 1 ? 'picture' : 'pictures'}</span>
      </button>
    {/each}
  </div>
  {#if !files.length}
    <p class="dim">Nothing matches.</p>
  {/if}
  {#if shown < files.length}
    <div class="more"><button onclick={() => (shown += STEP)}>Show more ({files.length - shown} left)</button></div>
  {/if}
</div>

<style>
  .filters { margin-bottom: 14px; }
  .selbar { margin-bottom: 12px; }
  .opened { margin-bottom: 16px; }
  .opened .row { margin-bottom: 10px; }
  .tile.on { border-color: var(--acc); }
  .shots { display: grid; grid-template-columns: repeat(auto-fill, minmax(130px, 1fr)); gap: 8px; max-height: 420px; overflow: auto; }
  .shot { display: flex; flex-direction: column; gap: 4px; padding: 6px; border: 1px solid var(--line); border-radius: 6px; cursor: pointer; }
  .shot:hover { border-color: var(--acc); }
  .shot.on { border-color: var(--acc); background: var(--sel); }
  .shot .img { height: 110px; border-radius: 4px; display: flex; align-items: center; justify-content: center; overflow: hidden; }
  .shot img { max-width: 100%; max-height: 100%; }
  .more { text-align: center; margin: 14px 0; }
</style>
