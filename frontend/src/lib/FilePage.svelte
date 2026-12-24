<script lang="ts">
  import { api, urls, kb, type EntryDetail, type FileUse } from './api'
  import { app } from './state.svelte'
  import { router, to, go, setTab } from './router.svelte'
  import { kindOf } from './places'
  import ModelViewer from './ModelViewer.svelte'
  import MoviePlayer from './MoviePlayer.svelte'
  import TextView from './TextView.svelte'
  import StatsView from './StatsView.svelte'
  import DataView from './DataView.svelte'
  import ReplaceModel from './ReplaceModel.svelte'
  import ReplaceAnimation from './ReplaceAnimation.svelte'
  import ReplaceCollision from './ReplaceCollision.svelte'
  import FileTextures from './FileTextures.svelte'
  import FileAudio from './FileAudio.svelte'
  import FileSongs from './FileSongs.svelte'
  import FileDetails from './FileDetails.svelte'
  import UsedBy from './UsedBy.svelte'
  import AddedFile from './AddedFile.svelte'
  import AddedDialog from './AddedDialog.svelte'
  import MovedNotice from './MovedNotice.svelte'

  let { id }: { id: number } = $props()
  // an added file that the folder's own build makes
  const isBuilt = $derived(app.entries.get(id)?.tag === 'added:built')

  type Note = { text: string; bad: boolean }
  let d = $state<EntryDetail | null>(null)
  let missing = $state(false)
  let uses = $state<FileUse[]>([])
  let commit = $state<string | null>(null)
  let tab = $state(router.tab)
  let section = $state(0)   // the model that the viewer shows
  let bank = $state('')     // and its animations
  let clip = $state('')
  let playedBank = $state('')
  let loads = $state(0)     // counts the changes, so that the viewer reads the model again
  let busy = $state(false)
  let rawNote = $state<Note | null>(null)
  let restoreNote = $state<Note | null>(null)
  let exportNote = $state<Note | null>(null)

  // A new file: clear what the last one showed, then load this one.
  $effect(() => {
    const cur = id
    if (isBuilt) void app.version // a build makes it again
    d = null; missing = false; uses = []; commit = null; bank = clip = ''
    rawNote = null; restoreNote = null; exportNote = null
    // an id that is not a whole number (file/79/text) is no file at all
    if (!Number.isInteger(cur)) { missing = true; return }
    api.entry(cur).then(x => { if (cur === id) { section = x.models[0]?.section ?? 0; d = x } }).catch(() => { if (cur === id) missing = true })
    api.uses(cur).then(r => { if (cur === id) { uses = r.uses ?? []; commit = r.commit } }).catch(() => {})
  })

  // Undo changed something: the same file again, with the page left as it is.
  let undos = app.undos
  $effect(() => {
    if (app.undos === undos) return
    undos = app.undos
    const cur = id
    rawNote = null; restoreNote = null
    api.entry(cur).then(x => { if (cur === id) { d = x; missing = false } }).catch(() => { if (cur === id) missing = true })
  })

  // The tabs are the things that decode from the file. Nothing decodes: the bytes are shown alone.
  const viewers = $derived.by(() => {
    const v: { id: string; label: string }[] = []
    if (!d) return v
    if (d.models.length) v.push({ id: 'model', label: '3D model' })
    if (d.textures.length) v.push({ id: 'textures', label: 'Textures' })
    if (d.audio.length) v.push({ id: 'audio', label: 'Audio' })
    if (d.songs.length) v.push({ id: 'songs', label: 'Songs' })
    if (d.hvqm4) v.push({ id: 'movie', label: 'Movie' })
    if (d.text) v.push({ id: 'text', label: 'Text' })
    if (d.roster) v.push({ id: 'stats', label: 'Stats' })
    return v
  })
  // "text:12" opens the text at string 12
  const part = $derived(tab.split(':'))
  const current = $derived(viewers.find(v => v.id === part[0])?.id ?? viewers[0]?.id ?? 'data')
  async function pick(t: string) { if (await setTab(t)) tab = t }

  // The one download the file's open part offers, in the format that part is.
  const main = $derived.by((): { href: string; label: string } | null => {
    if (!d) return null
    if (current === 'model') return { href: d.models.length > 1 ? urls.scene(d.id) : urls.glb(d.id, d.models[0].section), label: 'Download glTF' }
    if (current === 'textures') return { href: urls.texturesZip(d.id, false), label: 'Download textures (zip)' }
    if (current === 'audio') {
      if (d.group) return { href: urls.soundfont(d.id), label: 'Download soundfont' }
      if (d.audio.length === 1) return { href: urls.audioDownload(d.id, 0), label: 'Download WAV' }
    }
    return null
  })

  const owner = $derived(d ? app.ownerOf(d) : null)
  const folder = $derived(d ? d.path.split('/').slice(0, -1).join('/') : '')
  const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? '' : 's'}`
  // One line of plain facts: kind, what the file holds, size.
  const facts = $derived.by(() => {
    if (!d) return ''
    const p: string[] = [kindOf(d)]
    if (d.textures.length) p.push(plural(d.textures.length, 'texture'))
    if (d.models.length) p.push(`${plural(d.models.length, 'model')}, ${d.models.reduce((s, m) => s + m.triangles, 0).toLocaleString()} triangles`)
    if (d.group) p.push(`${plural(d.audio.length, 'sample')}, ${plural(d.sfx.length, 'sound effect')}`)
    else if (d.audio.length === 1) p.push(`${d.audio[0].seconds} s`)
    else if (d.audio.length) p.push(plural(d.audio.length, 'sound'))
    if (d.songs.length) p.push(plural(d.songs.length, 'song'))
    if (d.text) p.push(plural(d.text.count, 'string'))
    if (d.roster) p.push(`${plural(d.roster.rows, 'character')}, ${plural(d.roster.lineups, 'line-up')}`)
    if (d.hvqm4) p.push(`${d.hvqm4.video_frames} frames`)
    p.push(unmade ? 'not made yet' : kb(d.size))
    return p.join(' · ')
  })

  const isAdded = $derived(d?.archive === 'added')
  // added, but the build hasn't made it yet
  const unmade = $derived(isBuilt && d?.size === 0)
  const canReplace = $derived(app.canEditFile(id) && (d?.archive === 'ZZZZ.dat' || isAdded))
  const park = $derived(app.stadiums.some(s => s.files.some(f => f.entry === id)))

  // an added song takes any sound file, which is converted
  const isStream = $derived(app.entries.get(id)?.tag === 'added:stream')

  let copying = $state(false)
  async function makeCopy(name: string) {
    const r = await api.copyFile(id, name)
    await app.edited()
    copying = false
    go('file', r.id!)
  }
  // Data the game never loads is kept, but its files are shown with the rest.
  const showDataInDetails = $derived(viewers.length > 0 && d?.archive === 'ZZZZ.dat')

  // Reads the file again after a change, and the whole archive list with it.
  async function reload() {
    await app.edited()
    d = await api.entry(id)
    loads++
  }

  async function replaceRaw(f: File | null) {
    if (!f || !d) return
    busy = true; rawNote = { text: isStream ? 'converting…' : 'writing…', bad: false }
    try {
      const fd = new FormData(); fd.append('file', f)
      const r = await api.replace(d.id, fd)
      rawNote = { text: r.path ? `Saved to ${r.path}.` : `Replaced: ${kb(r.size)}. The original is backed up.`, bad: false }
      const others = await app.withOthers(d.id, d.copies ?? [], reload)
      if (rawNote) rawNote.text += others
    } catch (e: any) { rawNote = { text: e.message, bad: true } } finally { busy = false }
  }

  async function restore() {
    busy = true; restoreNote = null
    try {
      await api.restoreEntry(id)
      restoreNote = { text: 'Original restored.', bad: false }
      await reload()
    } catch (e: any) { restoreNote = { text: e.message, bad: true } } finally { busy = false }
  }

  async function exportFiles(opts: { png?: boolean; dolphin?: boolean; model?: string }) {
    if (!d) return
    exportNote = { text: 'exporting…', bad: false }
    try {
      const r = await api.extract(d.id, opts)
      exportNote = {
        text: opts.dolphin ? `saved ${r.written.length} texture(s) to ${r.dolphin_pack}; copy the ${app.game?.version ?? ''} folder into Dolphin's Load/Textures`
          : r.written.length ? `saved ${r.written.length} file(s) to ${r.written[0].replace(/[\/][^\/]*$/, '')}` : 'nothing to export',
        bad: false,
      }
    } catch (e: any) { exportNote = { text: e.message, bad: true } }
  }
</script>

<div class="page filepage">
  {#if missing}
    <p class="dim">There is no file {router.id}.</p>
  {:else if !d}
    <p class="dim">loading…</p>
  {:else}
    <div class="crumb">
      {#if owner}<a href={owner.href}>{owner.label}</a>
      {:else if kindOf(d) === 'text'}<a href={to('text')}>Text</a>
      {:else}<a href={to('files', folder)}>All files{folder ? ' · ' + folder : ''}</a>{/if}
    </div>
    <h1>{app.nameOf(d)}</h1>
    <div class="dim">{facts}</div>

    <div class="row actions">
      {#if main}<a class="btn main-btn" href={main.href}>{main.label}</a>{/if}
      {#if !unmade}<a class="btn" href={urls.data(d.id)}>Download raw file</a>{/if}
      {#if canReplace}
        {#if app.entries.get(id)?.tag !== 'added:sounds'}<label class="btn">Replace… <input type="file" accept={isStream ? 'audio/*,.wav,.mp3,.flac,.ogg,.m4a,.aac,.opus,.wma,.adp' : undefined} hidden disabled={busy} onchange={e => { const el = e.target as HTMLInputElement; replaceRaw(el.files?.[0] ?? null); el.value = '' }}></label>{/if}
      {/if}
      {#if app.canAdd && d.archive === 'ZZZZ.dat'}
        <button onclick={() => copying = true} title="Adds a second file like this one, for your C code to load">Make a copy…</button>
      {/if}
      {#if app.modified.includes(id)}
        <button class="danger" onclick={restore} disabled={busy}>Restore original</button>
      {/if}
      {#if d.archive === 'ZZZZ.dat' && !app.canEdit}
        <span class="dim small">{app.game?.writable ? 'Only music can be changed so far.' : 'This game is view only.'} <a href={to('settings')}>Prepare it for editing</a> to replace files.</span>
      {:else if d.archive === 'disc'}
        <span class="dim small">Music is replaced on the <a href={to('music')}>Music page</a>.</span>
      {/if}
      {#if rawNote}<span class="small {rawNote.bad ? 'warn' : 'ok'}">{rawNote.text}</span>{/if}
      {#if restoreNote}<span class="small {restoreNote.bad ? 'warn' : 'ok'}">{restoreNote.text}</span>{/if}
    </div>
    {#if isAdded}
      <AddedFile {id} />
    {:else if canReplace}
      <p class="dim small" style="margin:6px 0 0">{app.game?.project ? "A replacement is saved in the decomp folder's assets. Build puts it in the game." : 'Changes the extracted game. The original is kept, so you can restore it.'}</p>
    {/if}
    {#if d.copies?.length}
      <p class="dim small" style="margin:6px 0 0">The game keeps a second, identical copy of this file. Both are replaced and restored together.</p>
    {/if}

    {#if d.textures.length || d.models.length || d.group}
      <details class="more">
        <summary class="dim small">More</summary>
        <div class="row" style="margin-top:8px">
          {#if d.textures.length}
            <button onclick={() => exportFiles({ png: true })}>Export PNGs</button>
            <button onclick={() => exportFiles({ dolphin: true })} title="Writes the textures with Dolphin's dump names, ready to drop into Dolphin's Load/Textures">Dolphin texture pack</button>
            <a class="btn" href={urls.texturesZip(d.id)} title="All textures as PNG with Dolphin's dump names, zipped">Zip with Dolphin names</a>
          {/if}
          {#if d.models.length}
            <button onclick={() => exportFiles({ model: 'all' })} title="The model as COLLADA and OBJ, with the textures each format names">COLLADA and OBJ</button>
          {/if}
          {#if d.group && main?.href !== urls.soundfont(d.id)}
            <a class="btn" href={urls.soundfont(d.id)}>Soundfont (.sf2)</a>
          {/if}
        </div>
        {#if exportNote}<div class="small {exportNote.bad ? 'warn' : 'dim'}" style="margin-top:6px">{exportNote.text}</div>{/if}
      </details>
    {/if}

    <MovedNotice file={d.id} />

    {#if !unmade}<section class="block viewer">
      {#if viewers.length > 1}
        <div class="tabs">
          {#each viewers as v}
            <button class:on={current === v.id} onclick={() => pick(v.id)}>{v.label}</button>
          {/each}
        </div>
      {/if}
      {#if current === 'model'}
        {#key `${loads} ${app.undos}`}
          <ModelViewer entry={d.id} models={d.models} banks={d.banks} parts={d.parts} variants={d.variants} bind:section bind:bank bind:clip bind:playedBank overlay={park ? urls.collision(d.id) : undefined} />
        {/key}
        {#if canReplace}
          <div class="swap"><ReplaceModel id={d.id} {section} copies={d.copies ?? []} onchanged={reload} /></div>
        {/if}
        {#if canReplace && clip && playedBank}
          <div class="swap"><ReplaceAnimation id={d.id} {section} bank={playedBank} {clip} onchanged={reload} /></div>
        {/if}
        {#if canReplace && park}
          <div class="swap"><ReplaceCollision id={d.id} copies={d.copies ?? []} onchanged={reload} /></div>
        {/if}
      {:else if current === 'textures'}
        <FileTextures {d} onchanged={reload} />
      {:else if current === 'audio'}
        <FileAudio {d} onchanged={reload} />
      {:else if current === 'songs'}
        <FileSongs {d} {canReplace} onchanged={reload} />
      {:else if current === 'movie'}
        <MoviePlayer entry={d.id} />
      {:else if current === 'text'}
        <TextView entry={d.id} find={part[1] ?? ''} />
      {:else if current === 'stats'}
        <StatsView entry={d.id} />
      {:else}
        <DataView entry={d.id} size={d.size} />
      {/if}
    </section>{/if}

    {#if !isAdded}<UsedBy {uses} {commit} />{/if}

    <details class="details block">
      <summary>Details</summary>
      <FileDetails {d} showData={showDataInDetails} />
    </details>
  {/if}
</div>
{#if copying && d}
  <AddedDialog title="Make a copy of {app.nameOf(d)}" action="Make the copy" name={d.path.replace(/\.[^./]*$/, '') + '_copy'} onsave={makeCopy} onclose={() => copying = false} />
{/if}

<style>
  .actions { margin-top: 12px; }
  .main-btn { background: var(--acc); border-color: var(--acc); color: #0b1a2e; font-weight: 600; }
  .main-btn:hover { color: #0b1a2e; text-decoration: none; }
  .more > summary, .details > summary { cursor: pointer; margin-top: 10px; }
  .details > summary { color: var(--dim); font-weight: 600; font-size: 12px; text-transform: uppercase; letter-spacing: .05em; }
  .viewer { margin-top: 16px; }
  .swap { margin-top: 10px; }
</style>
