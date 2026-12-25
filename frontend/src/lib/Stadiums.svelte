<script lang="ts">
  // The stadiums: a gallery, and one park's page with its scene, textures, how the park
  // plays (the game's stadium tables) and files.
  import { api, urls, kb, type StadiumDetail, type PropModel } from './api'
  import { app } from './state.svelte'
  import { to, router } from './router.svelte'
  import ModelViewer, { type SceneProp } from './ModelViewer.svelte'
  import Thumb from './Thumb.svelte'
  import { stadiumShot } from './thumb3d'
  import ValueTable from './ValueTable.svelte'

  let filter = $state('')
  let err = $state('')
  let d = $state<StadiumDetail | null>(null)
  let loading = $state(false)
  let entry = $state<number | null>(null)     // the file shown in the viewer (a variant or a prop)
  let msg = $state('')
  let showProps = $state(true)   // draw the park's prop pack in the scene (waves, Chain Chomps, barrels...)
  let animateProps = $state(true)
  let propBank = $state('')

  // the stadium open, or null for the gallery
  const openId = $derived(router.id === '' ? null : Number(router.id))
  const pos = $derived(openId === null ? -1 : app.stadiums.findIndex(s => s.id === openId))
  const prev = $derived(pos > 0 ? app.stadiums[pos - 1] : null)
  const next = $derived(pos >= 0 && pos < app.stadiums.length - 1 ? app.stadiums[pos + 1] : null)
  const shownList = $derived(app.stadiums.filter(s => !filter.trim() || s.name.toLowerCase().includes(filter.trim().toLowerCase())))

  // Loads one park. A slow answer for a park the user has left is dropped.
  let seq = 0
  let lastId: number | null = null
  async function load(id: number, fresh: boolean) {
    const my = ++seq
    err = ''; loading = true
    if (fresh) { d = null; entry = null; propBank = '' }
    try {
      const x = await api.stadium(id)
      if (my !== seq) return
      d = x
      if (fresh || entry === null) entry = x.files[0]?.entry ?? null
    } catch (e: any) {
      if (my === seq) err = e.message
    } finally {
      if (my === seq) loading = false
    }
  }
  $effect(() => {
    const id = openId
    app.game
    if (id === null) { seq++; d = null; err = ''; lastId = null; return }
    if (Number.isNaN(id)) { seq++; d = null; err = 'No stadium with that number.'; return }
    const fresh = id !== lastId
    lastId = id
    load(id, fresh)
  })

  const shownFile = $derived(d ? d.files.find(f => f.entry === entry) ?? null : null)
  const shownProp = $derived(d ? d.props.find(p => p.entry === entry) ?? null : null)
  const shown = $derived(shownFile ?? shownProp)
  // what the scene draws of the prop pack: models the pack places itself and the copies game.rel
  // stands around the park, in the day or night make that suits the shown file. Things that only
  // appear mid-game (rolling barrels, sandstorms, fireballs) have no resting place and stay out.
  // animations that happen once (a block or barrel breaking, a plant eating): not something to loop in the scene
  const ONE_SHOT = /clash|parts00_01|eat|nomikomi|throw|modori|open/
  const forSky = (m: PropModel) => !m.when || m.when === (shownFile?.sky?.night ? 'night' : 'day')
  const sceneProps = $derived<SceneProp[]>(!d || !shownFile || !showProps ? [] : d.props.flatMap(p =>
    p.models.filter(m => (m.fixed || m.instances.length) && forSky(m)).map(m => ({
      url: urls.glb(p.entry, m.section, m.banks.filter(b => !ONE_SHOT.test(b.name)).map(b => b.key).join(',') || undefined),
      instances: m.fixed ? null : m.instances }))))
  const unplaced = $derived(!d ? 0 : d.props.reduce((n, p) => n + p.models.filter(m => !m.fixed && !m.instances.length).length, 0))
  // day/night from the sky dome's texture; the same letter keeps files apart when two are alike
  const variantLabel = (f: { slots?: number[]; sky?: { night: boolean } | null }) => {
    if (!d) return ''
    const kind = f.sky ? (f.sky.night ? 'night' : 'day') : 'stadium'
    const twins = d.files.filter(x => (x.sky ? (x.sky.night ? 'night' : 'day') : 'stadium') === kind)
    return twins.length > 1 ? `${kind} ${String.fromCharCode(65 + twins.indexOf(f as any))}` : kind
  }
  // the curated stadium tables: how the park plays
  const parkTables = $derived(app.tables.filter(t => t.curated && t.about === 'stadium'))

  async function exportDolphin() {
    if (!entry) return
    msg = 'exporting…'
    try { const r = await api.extract(entry, { dolphin: true }); msg = `saved ${r.written.length} texture(s) to ${r.dolphin_pack}; copy the folder in it into Dolphin's Load/Textures` } catch (e: any) { msg = e.message }
  }
  async function exportAll() {
    if (!entry) return
    msg = 'exporting…'
    try { const r = await api.extract(entry, { png: true, model: 'both' }); msg = `saved ${r.written.length} files to ${r.written[0].replace(/[\\/][^\\/]*$/, '')}` } catch (e: any) { msg = e.message }
  }
</script>

<div class="page">
  {#if openId === null}
    <div class="pagehead">
      <h1>Stadiums</h1>
      <input type="search" placeholder="Find a stadium" bind:value={filter}>
    </div>
    {#if !app.stadiums.length}
      <div class="dim">No stadiums found.</div>
    {/if}
    <div class="tiles">
      {#each shownList as s (s.id)}
        <a class="tile" href={to('stadiums', s.id)}>
          <span class="pic checker"><Thumb model={stadiumShot(s)} tex={s.thumb} /></span>
          <span class="nm">{s.name}</span>
        </a>
      {/each}
    </div>
  {:else}
    <div class="crumb"><a href={to('stadiums')}>Stadiums</a></div>
    {#if err}
      <div class="card warn">{err}</div>
    {:else if !d}
      <div class="dim">{loading ? 'loading…' : ''}</div>
    {:else}
      <div class="pagehead">
        <div>
          <h1>{d.name}</h1>
          <div class="dim small">stadium {d.id + 1} of 7 · {d.files.length} file{d.files.length === 1 ? '' : 's'}{d.props.length ? ` · ${d.props.length} prop${d.props.length === 1 ? '' : 's'}` : ''}</div>
        </div>
        <div class="row">
          <button onclick={exportAll} disabled={!entry} title="Writes the shown file's models (glTF and OBJ) and its textures as PNG into the extracted folder">Export this file</button>
          <button onclick={exportDolphin} disabled={!entry} title="Writes the shown file's textures with Dolphin's dump names into extracted/dolphin, in a folder named after the game's ID that you can drop into Dolphin's Load/Textures">Dolphin texture pack</button>
          {#if msg}<span class="dim small">{msg}</span>{/if}
        </div>
      </div>
      <div class="small">
        {#if prev}<a href={to('stadiums', prev.id)}>← {prev.name}</a>{/if}
        {#if prev && next} · {/if}
        {#if next}<a href={to('stadiums', next.id)}>{next.name} →</a>{/if}
      </div>

      <section class="block">
        <h2>Scene</h2>
        <div class="pick">
          <div class="group">
            <span class="lbl">File</span>
            {#each d.files as f}<button class="chip" class:on={entry === f.entry} onclick={() => (entry = f.entry)} title={`${(f.triangles ?? 0).toLocaleString()} triangles · ${f.textures} textures · ${kb(f.size)} · table slots ${(f.slots ?? []).join(', ')}`}>{#if f.sky}<i class="sky" style="background:rgb({f.sky.rgb.join(',')})"></i>{/if}{variantLabel(f)}</button>{/each}
          </div>
          {#if d.props.length}
            <div class="group">
              <span class="lbl">Props</span>
              <label title={`draw the park's props in the stadium scene: scenery where the pack places it, and the copies the game's placement tables stand around the park` + (unplaced ? `. ${unplaced} object(s) the game only moves from code have no resting place and are left out; pick the pack to see them` : '')}><input type="checkbox" bind:checked={showProps}> in scene</label>
              <label title="loop each prop's animation in the scene (palm trees, boats, bench plants, signs)"><input type="checkbox" bind:checked={animateProps} disabled={!showProps}> animated</label>
              {#each d.props as p}<button class="chip" class:on={entry === p.entry} onclick={() => (entry = p.entry)} title={`${p.triangles.toLocaleString()} triangles · ${p.textures} textures`}>{p.name}</button>{/each}
            </div>
          {/if}
        </div>
        {#if entry !== null && shown}
          {#key entry}
            {#if shownFile}
              <ModelViewer {entry} models={shown.models ?? []} whole={true} height="62vh" overlay={urls.collision(entry)} props={sceneProps} {animateProps} />
            {:else if shownProp}
              <!-- a prop pack holds many objects around one origin: one at a time, each with only its own animations -->
              <ModelViewer {entry} models={shownProp.models} banks={shownProp.banks} bind:bank={propBank} height="62vh" />
            {/if}
          {/key}
          <p class="dim small" style="margin:8px 0 0" title={shownFile ? 'Every model section of the file drawn together' : "The pack's objects one at a time; the animation list holds only the shown object's own."}>
            {shownFile ? 'Whole stadium' : 'Prop'}{shown.models ? ` · ${shown.models.length} models` : ''}
            · <a href={to('file', entry)}>Replace a model with your own</a>
          </p>
        {/if}
      </section>

      {#if entry !== null && shown}
        <section class="block">
          <h2>Textures</h2>
          {#await api.entry(entry)}
            <div class="dim">loading…</div>
          {:then e}
            <div class="texgrid">
              {#each e.textures as t}
                <a class="tex" href={to('file', entry)} title={`#${t.n} ${t.width}×${t.height} ${t.fmt}`}>
                  <div class="checker"><img loading="lazy" src={urls.tex(entry, t.n)} alt="" style="max-width:128px;max-height:128px"></div>
                  <span class="dim small">{t.width}×{t.height} {t.fmt}</span>
                </a>
              {/each}
            </div>
          {/await}
        </section>
      {/if}

      {#if parkTables.length}
        <section class="block">
          <h2>How the park plays</h2>
          {#each parkTables as t (t.key)}
            <div class="ptable">
              <div class="row" style="justify-content:space-between">
                <h3>{t.title ?? t.name}</h3>
                <a class="small" href={to('values', t.key)}>Compare all stadiums</a>
              </div>
              <ValueTable key_={t.key} only={d.id} compact />
            </div>
          {/each}
        </section>
      {/if}

      <section class="block">
        <h2>Files</h2>
        <table>
          <thead><tr><th>what</th><th>models</th><th>size</th><th></th></tr></thead>
          <tbody>
            {#each d.files as f}
              <tr>
                <td><a href={to('file', f.entry)}>{variantLabel(f)}</a>{#if app.modified.includes(f.entry)} <span class="dot" title="changed"></span>{/if} <span class="dim small">(table slots {(f.slots ?? []).join(', ')})</span></td>
                <td class="dim">{(f.triangles ?? 0).toLocaleString()} triangles · {f.textures} textures · {f.sections} sections</td>
                <td class="dim">{kb(f.size)}</td>
                <td><a href={urls.data(f.entry)}>download</a></td>
              </tr>
            {/each}
            {#each d.props as p}
              <tr>
                <td><a href={to('file', p.entry)}>prop: {p.name}</a>{#if app.modified.includes(p.entry)} <span class="dot" title="changed"></span>{/if}</td>
                <td class="dim">{p.triangles.toLocaleString()} triangles · {p.textures} textures</td>
                <td></td>
                <td><a href={urls.data(p.entry)}>download</a></td>
              </tr>
            {/each}
          </tbody>
        </table>
        <p class="dim small" style="margin-top:10px" title="The game's stadium table has three slots per stadium; a stadium with fewer files uses one file for several slots.">Some files serve more than one table slot.</p>
      </section>
    {/if}
  {/if}
</div>

<style>
  .pagehead input[type="search"] { min-width: 240px; }
  .pick { display: flex; flex-wrap: wrap; gap: 6px 22px; margin-bottom: 10px; }
  .group { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
  .lbl { color: var(--dim); font-size: 12px; text-transform: uppercase; letter-spacing: .05em; margin-right: 4px; }
  .chip { padding: 4px 10px; border-radius: 14px; font-size: 13px; }
  .chip.on { border-color: var(--acc); background: var(--sel); }
  .sky { display: inline-block; width: 10px; height: 10px; border-radius: 5px; margin-right: 6px; vertical-align: -1px; border: 1px solid rgba(255,255,255,.25); }
  .small { font-size: 12px; }
  .texgrid { display: flex; flex-wrap: wrap; gap: 8px; }
  .tex { display: flex; flex-direction: column; align-items: center; gap: 3px; padding: 6px; background: var(--panel); border: 1px solid var(--line); border-radius: 6px; color: var(--fg); }
  .tex:hover { border-color: var(--acc); text-decoration: none; }
  .tex .checker { display: inline-block; }
  .ptable { margin-bottom: 16px; }
  .ptable h3 { margin: 8px 0 6px; font-size: 15px; }
  .dot { display: inline-block; width: 8px; height: 8px; border-radius: 4px; background: #3fb950; margin-left: 4px; vertical-align: 1px; }
  table { width: 100%; }
  td { padding: 4px 10px; }
</style>
