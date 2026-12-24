<script lang="ts">
  // The roster: a gallery of the game's characters, and one character's page with its
  // 3D view, voice, stats, files and slot cloning, all on one scrolling page.
  import { api, urls, kb, KIND_LABEL, type EntryDetail, type RosterDetail, type RosterFile, type SlotInfo } from './api'
  import { app } from './state.svelte'
  import { to, router } from './router.svelte'
  import ModelViewer from './ModelViewer.svelte'
  import ReplaceAnimation from './ReplaceAnimation.svelte'
  import Thumb from './Thumb.svelte'
  import { characterShot } from './thumb3d'
  import StatsView from './StatsView.svelte'
  import FileTextures from './FileTextures.svelte'
  import ReplaceSound from './ReplaceSound.svelte'

  let filter = $state('')
  let err = $state('')
  let d = $state<RosterDetail | null>(null)
  let loadingDetail = $state(false)
  let modelRole = $state('')       // which of the character's models is shown
  let bank = $state('')            // animation bank shown in the viewer
  let clip = $state('')            // and the animation
  let playedBank = $state('')
  let animated = $state(0)         // counts the animations and textures replaced, so that the viewer reads them again
  let pose = $state<number | undefined>(undefined)   // hand pose for an equipment model (the bat pose)
  let exportMsg = $state('')
  let exporting = $state(false)

  // the character open, or null for the gallery
  const openId = $derived(router.id === '' ? null : Number(router.id))
  const pos = $derived(openId === null ? -1 : app.roster.findIndex(c => c.id === openId))
  const prev = $derived(pos > 0 ? app.roster[pos - 1] : null)
  const next = $derived(pos >= 0 && pos < app.roster.length - 1 ? app.roster[pos + 1] : null)
  const shown = $derived(app.roster.filter(c => {
    const q = filter.trim().toLowerCase()
    return !q || c.name.toLowerCase().includes(q) || c.slots.some(s => s.name.toLowerCase().includes(q))
  }))

  // Loads one character. A slow answer for a character the user has left is dropped.
  let seq = 0
  let lastId: number | null = null
  async function load(id: number, fresh: boolean) {
    const my = ++seq
    err = ''; loadingDetail = true
    if (fresh) { d = null; variant = undefined; bank = ''; pose = undefined; modelRole = '' }
    try {
      const x = await api.character(id)
      if (my !== seq) return
      d = x
      if (fresh || !x.models.some(m => m.role === modelRole)) modelRole = x.models[0]?.role ?? ''
    } catch (e: any) {
      if (my === seq) err = e.message
    } finally {
      if (my === seq) loadingDetail = false
    }
  }
  $effect(() => {
    const id = openId
    app.game
    if (id === null) { seq++; d = null; err = ''; lastId = null; return }
    if (Number.isNaN(id)) { seq++; d = null; err = 'No character with that number.'; return }
    const fresh = id !== lastId
    lastId = id
    load(id, fresh)
  })

  // Undo changed something: the same character again
  let undos = app.undos
  $effect(() => {
    if (app.undos === undos) return
    undos = app.undos
    voiceNote = null
    if (openId !== null && !Number.isNaN(openId)) load(openId, false)
    if (showClone) loadSlots()
    const t = texId
    if (t !== null) api.entry(t).then(x => { if (t === texId) texDetail = x }).catch(() => {})
  })

  const statsEntry = $derived([...app.entries.values()].find(e => e.kind === 'roster')?.id)
  const model = $derived(d?.models.find(m => m.role === modelRole) ?? d?.parts.find(m => m.role === modelRole) ?? d?.models[0] ?? null)
  const isBody = $derived(!!d && d.models.some(m => m.role === modelRole))
  // the viewer takes the entry's own bank list; the roster's banks carry friendlier labels
  const viewerBanks = $derived(d && isBody ? d.banks.map(b => ({ key: b.key, entry: b.entry, section: 0, label: b.label, sequences: b.playable })) : [])
  let variant = $state<number | undefined>()   // the colour slot shown; undefined = the base one
  // texture-set variants recolour the shown model; a variant with a model of its own (red Dry Bones) swaps it
  const viewerVariants = $derived(d && isBody ? d.variants.filter(v => v.slot !== d!.slot && (v.texture_entry !== null || v.models?.[modelRole] !== undefined))
    .map(v => ({ slot: v.slot, name: v.name, entry: v.texture_entry ?? undefined, model: v.models?.[modelRole] })) : [])
  const viewerParts = $derived(d && isBody ? d.viewer_parts.flatMap(p => [`L_${p}`, `R_${p}`]) : [])

  // Copies (same role, size and slot) show as one row.
  type FileRow = { first: RosterFile; entries: number[] }
  const fileRows = $derived.by(() => {
    const rows = new Map<string, FileRow>()
    for (const f of d?.files ?? []) {
      const k = `${f.role}|${f.size}|${f.slot}`
      const r = rows.get(k)
      if (r) r.entries.push(f.entry)
      else rows.set(k, { first: f, entries: [f.entry] })
    }
    return [...rows.values()]
  })
  const changed = (ids: number[]) => ids.some(id => app.modified.includes(id))

  // textures: the file of the model shown, or of the colour variant when that has its own
  const texId = $derived.by(() => {
    if (!d || !model) return null
    const v = d.variants.find(x => x.slot === variant)
    return v?.texture_entry ?? model.entry
  })
  const texVariant = $derived(d?.variants.find(x => x.slot === variant && x.texture_entry !== null) ?? null)
  let texDetail = $state<EntryDetail | null>(null)
  let texSeq = 0
  $effect(() => {
    const id = texId
    const my = ++texSeq
    if (id === null) { texDetail = null; return }
    api.entry(id).then(x => { if (my === texSeq) texDetail = x }).catch(() => { if (my === texSeq) texDetail = null })
  })
  // after a change: the file is read again, and so is the archive list
  async function textureChanged() {
    await app.edited()
    animated++
    if (texId !== null) texDetail = await api.entry(texId)
  }
  const hasLowDetail = $derived(!!d?.models.some(m => m.role === 'low-detail model'))

  // voice
  let player: HTMLAudioElement | undefined = $state()
  let playing = $state<number | null>(null)
  let replacing = $state<number | null>(null)     // the clip whose sound is being replaced
  let clipChanged = $state<number[]>([])          // clips replaced in the game
  let voiceNote = $state<{ text: string; bad: boolean } | null>(null)
  $effect(() => {
    const e = d?.sounds?.entry
    void app.version
    if (e === undefined || !app.canEdit) { clipChanged = []; return }
    api.changedSounds(e).then(r => (clipChanged = r.changed)).catch(() => (clipChanged = []))
  })
  function play(n: number) {
    if (!d?.sounds) return
    playing = n
    queueMicrotask(() => { if (player) { player.src = urls.audio(d!.sounds!.entry, n); player.load(); player.play().catch(() => {}) } })
  }
  // what the game plays a clip for; a clip can have more than one use
  const usesOf = (n: number) => (d?.sounds?.sfx ?? []).filter(f => f.name && f.streams.includes(n))
  const clipName = (n: number) => [...new Set(usesOf(n).map(f => f.name))].join(' / ') || `Clip ${n + 1}`
  const clipNote = (n: number) => usesOf(n).map(f => f.symbol + (f.note ? `: ${f.note}` : '') + (f.probable ? ' (probable)' : '')).join('\n')
  // a replace is done: the form closes and the character is read again
  async function clipDone(text: string) {
    replacing = null
    voiceNote = { text, bad: false }
    await app.edited()
    if (openId !== null) await load(openId, false)
  }
  async function restoreClip(n: number) {
    voiceNote = null
    try {
      await api.restoreSound(d!.sounds!.entry, n, false)
      voiceNote = { text: `Restored ${clipName(n)}`, bad: false }
      await app.edited()
      if (openId !== null) await load(openId, false)
    } catch (e: any) { voiceNote = { text: e.message, bad: true } }
  }

  // export
  async function exportAll(what: string) {
    if (!d) return
    exporting = true; exportMsg = 'exporting…'
    try { const r = await api.exportCharacter(d.id, what); exportMsg = `${r.written.length} files written to ${r.dest}\\${d.name}` }
    catch (e: any) { exportMsg = e.message } finally { exporting = false }
  }

  // slot cloning, folded away at the end of the page
  let showClone = $state(false)
  let slots = $state<SlotInfo[]>([])
  let editable = $state(false)
  let source = $state(2)
  let target = $state(1)
  let copy = $state(true)
  let busy = $state(false)
  let msg = $state('')
  let ok = $state(false)
  async function loadSlots() { try { const r = await api.characters(); slots = r.slots; editable = r.editable } catch (e: any) { msg = e.message } }
  $effect(() => { if (showClone) loadSlots() })
  async function reread() {
    await app.cloned(); await loadSlots()
    if (openId !== null) await load(openId, true)
  }
  async function clone() {
    busy = true; msg = 'cloning… (copying the character files takes a few seconds)'; ok = false
    try {
      const r = await api.cloneCharacter(source, target, copy)
      msg = `${r.target_name} now plays as ${r.source_name}: ${r.copied} files copied, ${r.shared} descriptors shared.`
      ok = true; await reread()
    } catch (e: any) { msg = e.message } finally { busy = false }
  }
  async function restore(slot: number) {
    busy = true; msg = 'restoring…'; ok = false
    try { await api.restoreCharacter(slot); msg = `Slot ${slot} restored.`; ok = true; await reread() } catch (e: any) { msg = e.message } finally { busy = false }
  }
  const cloned = $derived(slots.filter(s => s.clone_of !== null))
  // the page is long: links to its parts, which stay at the top while it scrolls
  let page: HTMLDivElement | undefined = $state()
  const parts = $derived(!d ? [] : ['3D view', ...(model ? ['Textures'] : []), ...(d.sounds?.samples.length ? ['Voice'] : []),
    ...(statsEntry !== undefined ? ['Stats'] : []), 'Files'])
  function jump(name: string) {
    const h = [...(page?.querySelectorAll('section > h2') ?? [])].find(x => x.textContent === name)
    h?.parentElement?.scrollIntoView({ behavior: 'smooth' })
  }
  const secs = (s: number) => s >= 1 ? s.toFixed(2) + ' s' : Math.round(s * 1000) + ' ms'
</script>

<div class="page" bind:this={page}>
  {#if openId === null}
    <div class="pagehead">
      <h1>Characters</h1>
      <input type="search" placeholder="Find a character" bind:value={filter}>
    </div>
    {#if !app.roster.length}
      <div class="dim">No characters found.</div>
    {:else if !shown.length}
      <div class="dim">No character matches “{filter}”.</div>
    {/if}
    <div class="tiles">
      {#each shown as c (c.id)}
        <a class="tile" href={to('characters', c.id)}>
          <span class="pic checker"><Thumb model={characterShot(c)} tex={c.thumb} /></span>
          <span class="nm">{c.name}</span>
          {#if c.variants > 1}<span class="dim small">{c.variants} colours</span>{/if}
        </a>
      {/each}
    </div>
  {:else}
    <div class="crumb"><a href={to('characters')}>Characters</a></div>
    {#if err}
      <div class="card warn">{err}</div>
    {:else if !d}
      <div class="dim">{loadingDetail ? 'loading…' : ''}</div>
    {:else}
      <div class="pagehead">
        <div>
          <h1>{d.name}</h1>
          <div class="dim small">character {d.id + 1} of 32 · roster slot {d.slot}{#if d.variants.length > 1} · {d.variants.length} colours{/if}</div>
        </div>
        <div class="row">
          <button onclick={() => exportAll('models,textures,sounds')} disabled={exporting} title="Writes the model (glb and dae with every animation, obj), textures, colour variants and voice clips into the extracted folder">Download everything</button>
          <button onclick={() => exportAll('dolphin')} disabled={exporting} title="Writes every texture of this character with Dolphin's dump names into extracted/dolphin, in a folder named after the game's ID that you can drop into Dolphin's Load/Textures">Dolphin texture pack</button>
          {#if exportMsg}<span class="dim small">{exportMsg}</span>{/if}
        </div>
      </div>
      <div class="small">
        {#if prev}<a href={to('characters', prev.id)}>← {prev.name}</a>{/if}
        {#if prev && next} · {/if}
        {#if next}<a href={to('characters', next.id)}>{next.name} →</a>{/if}
      </div>

      <nav class="jump" aria-label="Parts of this page">
        {#each parts as p}<button onclick={() => jump(p)}>{p}</button>{/each}
      </nav>

      <section class="block">
        <h2>3D view</h2>
        <div class="pick">
          <div class="group">
            <span class="lbl">Model</span>
            {#each d.models as m}<button class="chip" class:on={modelRole === m.role} onclick={() => { modelRole = m.role; pose = undefined }} title={`${m.triangles.toLocaleString()} triangles · ${m.textures} textures`}>{m.role}</button>{/each}
          </div>
          {#if d.parts.length}
            <div class="group">
              <span class="lbl">Equipment</span>
              {#each d.parts as p}
                <button class="chip" class:on={modelRole === p.role && pose === undefined} onclick={() => { modelRole = p.role; pose = undefined }} title={`${p.triangles.toLocaleString()} triangles${p.poses ? ` · ${p.poses} hand poses` : ''}`}>{p.role}</button>
                {#if p.bat_pose !== null && p.bat_pose !== undefined}<button class="chip" class:on={modelRole === p.role && pose === p.bat_pose} onclick={() => { modelRole = p.role; pose = p.bat_pose! }} title="the hand's bat pose: the bat is modelled inside the hand and pulled out by this pose">{p.role} with bat</button>{/if}
              {/each}
            </div>
          {/if}
        </div>
        {#if model}
          {#key model.entry + ':' + model.section + ':' + app.undos + ':' + animated}
            <ModelViewer entry={model.entry} models={model.models} banks={viewerBanks} parts={viewerParts} variants={viewerVariants} ownName={d.variants[0]?.name} bind:bank bind:clip bind:playedBank bind:variant height="56vh" {pose} />
          {/key}
          <p class="dim small" style="margin:8px 0 0" title={isBody ? 'Pick an animation bank to play its animations. The colour list draws the model with a variant\'s textures. Hands, gloves and the bat attach to the wrists; the bat is built into the batting hands and pulled out by a hand pose.' : ''}>
            {model.role}: {model.meshes.join(', ')} · {model.triangles.toLocaleString()} triangles · {model.textures ? model.textures + ' textures' : 'body textures'} · {kb(model.size)}
          </p>
          {#if app.canEdit && clip && playedBank}
            <div style="margin-top:12px"><ReplaceAnimation id={model.entry} section={model.section} bank={playedBank} {clip} onchanged={async () => { await app.edited(); animated++ }} /></div>
          {/if}
        {/if}
      </section>

      {#if model}
        <section class="block">
          <h2>Textures</h2>
          {#if texDetail}
            <p class="dim small" style="margin-top:0">
              These textures are in {app.nameOf(texDetail)}{texVariant ? `, for the colour ${texVariant.name}` : ''}.{#if hasLowDetail}{' '}{#if modelRole === 'low-detail model'}The game shows this model for players further away, such as the pitcher.{:else}The game shows the <button class="link" onclick={() => { modelRole = 'low-detail model'; pose = undefined }}>low-detail model</button> for players further away, such as the pitcher, and it has its own textures to change.{/if}{/if}
            </p>
            {#if texDetail.textures.length}
              {#key texDetail.id}<FileTextures d={texDetail} onchanged={textureChanged} />{/key}
            {:else}
              <div class="dim small">No textures are in this file.</div>
            {/if}
          {:else}
            <div class="dim small">loading…</div>
          {/if}
        </section>
      {/if}

      {#if d.sounds && d.sounds.samples.length}
        <section class="block">
          <h2>Voice</h2>
          <p class="dim small" style="margin-top:0" title="MusyX sound-effect group {d.sounds.group}">Every clip the game plays for them. Click to play; each one downloads as a WAV.</p>
          <div class="clips">
            {#each d.sounds.samples as s}
              <div class="clip" class:on={playing === s.n}>
                <button class="play" onclick={() => play(s.n)} title={s.label}>{playing === s.n ? '⏹' : '▶'}</button>
                <span class="nm" title={clipNote(s.n)}>{clipName(s.n)}{#if clipChanged.includes(s.n)} <span class="dot" title="changed"></span>{/if}</span>
                <span class="dim small">{secs(s.seconds)}</span>
                <a class="small" href={urls.audioDownload(d.sounds.entry, s.n)}>WAV</a>
                {#if app.canEdit}
                  <button class="small" onclick={() => { replacing = replacing === s.n ? null : s.n; voiceNote = null }}>Replace…</button>
                  {#if clipChanged.includes(s.n)}<button class="small" onclick={() => restoreClip(s.n)}>Restore</button>{/if}
                {/if}
              </div>
            {/each}
          </div>
          {#if replacing !== null}
            {@const s = d.sounds.samples.find(x => x.n === replacing)}
            {#if s}
              {#key s.n}<ReplaceSound entry={d.sounds.entry} sample={s.n} stereo={false} rate={s.rate} name={clipName(s.n)} oncancel={() => (replacing = null)} ondone={clipDone} />{/key}
            {/if}
          {/if}
          {#if voiceNote}<p class={voiceNote.bad ? 'warn small' : 'ok small'} style="margin:6px 0 0">{voiceNote.text}</p>{/if}
          <audio bind:this={player} onended={() => (playing = null)} style="display:none"></audio>
          <div class="row" style="margin-top:12px">
            <button onclick={() => exportAll('sounds')} disabled={exporting}>Export all clips as WAV</button>
            <a class="btn" href={urls.data(d.sounds.entry)}>Download sound group</a>
            <a class="small" href={to('file', d.sounds.entry)}>open file</a>
          </div>
        </section>
      {/if}

      {#if statsEntry !== undefined}
        <section class="block">
          <h2>Stats</h2>
          <StatsView entry={statsEntry} only={variant ?? d.slot} />
        </section>
      {/if}

      <section class="block">
        <h2>Files</h2>
        <p class="dim small" style="margin-top:0">Every file the game's tables tie to this character.</p>
        <table>
          <thead><tr><th>What</th><th>For</th><th>Type</th><th>Size</th><th></th></tr></thead>
          <tbody>
            {#each fileRows as r (`${r.first.role}|${r.first.size}|${r.first.slot}`)}
              <tr>
                <td><a href={to('file', r.first.entry)}>{r.first.role}</a>{#if changed(r.entries)} <span class="dot" title="changed"></span>{/if}</td>
                <td class="dim">{r.first.slot === null ? '' : d.variants.find(v => v.slot === r.first.slot)?.name ?? `slot ${r.first.slot}`}</td>
                <td class="dim">{KIND_LABEL[r.first.kind] ?? r.first.kind}{#if r.first.textures} · {r.first.textures} tex{/if}{#if r.first.audio} · {r.first.audio} clips{/if}{#if r.entries.length > 1} · {r.entries.length} copies{/if}</td>
                <td class="dim">{kb(r.first.size)}</td>
                <td><a href={urls.data(r.first.entry)}>download</a></td>
              </tr>
            {/each}
          </tbody>
        </table>
        <div class="row" style="margin-top:12px">
          <button onclick={() => exportAll('files')} disabled={exporting}>Export all files to a folder</button>
          <button onclick={() => exportAll('textures')} disabled={exporting}>Export textures as PNG</button>
        </div>
      </section>

      <details class="clonebox" bind:open={showClone}>
        <summary>Slot cloning <span class="dim">make one roster slot play as another character</span></summary>
        <div class="card" style="margin-top:8px">
          {#if !editable}
            <p class="warn" style="margin:0">Editing needs an extracted game with ZZZZ.dat and aaaa.dat. Use <a href={to('settings')}>Prepare for editing</a> in Settings.</p>
          {:else}
            <div class="row">
              <label>Play as <select bind:value={source} disabled={busy}>{#each slots as s}<option value={s.slot}>{s.slot} · {s.name}</option>{/each}</select></label>
              <span class="dim">→</span>
              <label>in slot <select bind:value={target} disabled={busy}>{#each slots as s}<option value={s.slot} disabled={s.clone_of !== null}>{s.slot} · {s.name}{s.clone_of !== null ? ' (cloned)' : ''}</option>{/each}</select></label>
              <button class="primary" onclick={clone} disabled={busy || source === target}>Clone</button>
              <label class="dim"><input type="checkbox" bind:checked={copy} disabled={busy}> copy the files so the clone can be retextured on its own</label>
            </div>
            {#if cloned.length}
              <table style="margin-top:10px"><tbody>
                {#each cloned as s}<tr><td>{s.slot} · {s.name}</td><td>plays as <span class="ok">{s.clone_of_name}</span> <span class="dim">({s.copy ? 'copied files' : 'shared files'})</span></td><td><button class="danger" onclick={() => restore(s.slot)} disabled={busy}>Restore</button></td></tr>{/each}
              </tbody></table>
            {/if}
          {/if}
          {#if msg}<p class={ok ? 'ok' : busy ? 'dim' : 'warn'} style="margin:10px 0 0">{msg}</p>{/if}
        </div>
      </details>
    {/if}
  {/if}
</div>

<style>
  .jump { position: sticky; top: 0; z-index: 5; display: flex; gap: 4px; margin: 10px 0 0; padding: 8px 0; background: var(--bg); border-bottom: 1px solid var(--line); }
  .jump button { background: none; border: none; color: var(--acc); padding: 4px 10px; }
  .jump button:hover { background: var(--panel2); }
  .page :global(section.block) { scroll-margin-top: 56px; }
  .link { background: none; border: none; padding: 0; font: inherit; color: var(--acc); }
  .pagehead input[type="search"] { min-width: 240px; }
  .pick { display: flex; flex-wrap: wrap; gap: 6px 22px; margin-bottom: 10px; }
  .group { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
  .lbl { color: var(--dim); font-size: 12px; text-transform: uppercase; letter-spacing: .05em; margin-right: 4px; }
  .chip { padding: 4px 10px; border-radius: 14px; font-size: 13px; }
  .chip.on { border-color: var(--acc); background: var(--sel); }
  .small { font-size: 12px; }
  .clips { display: grid; grid-template-columns: repeat(auto-fill, minmax(330px, 1fr)); gap: 6px; }
  .clip { display: flex; align-items: center; gap: 8px; background: var(--panel); border: 1px solid var(--line); border-radius: var(--radius); padding: 5px 8px; }
  .clip.on { border-color: var(--acc); }
  .clip .nm { flex: 1; }
  .clip > * { white-space: nowrap; flex-shrink: 0; }
  .play { width: 30px; height: 30px; padding: 0; border-radius: 15px; }
  .dot { display: inline-block; width: 8px; height: 8px; border-radius: 4px; background: #3fb950; margin-left: 6px; vertical-align: 1px; }
  table { width: 100%; }
  td { padding: 4px 10px; }
  .clonebox { margin: 24px 0 16px; }
  .clonebox summary { cursor: pointer; color: var(--dim); }
  .clonebox summary:hover { color: var(--fg); }
</style>
