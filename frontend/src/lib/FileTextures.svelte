<script lang="ts">
  import { tick } from 'svelte'
  import { api, urls, type EntryDetail } from './api'
  import { app } from './state.svelte'

  let { d, onchanged }: { d: EntryDetail; onchanged: () => Promise<void> } = $props()

  type Note = { text: string; bad: boolean; detail?: string }
  let big = $state<number | null>(null)     // the texture number open in full size
  let note = $state<Note | null>(null)
  let busy = $state(false)
  let keepSize = $state(false)              // keep the PNG's own size and rebuild the file around it
  let bigEl: HTMLElement | undefined = $state()
  let scrollBack = 0                        // where the list was, in the page that scrolls (main)
  const scroller = () => document.querySelector('main') as HTMLElement | null

  const cur = $derived(big === null ? null : d.textures.find(t => t.n === big) ?? null)
  // an added copy, or one made of PNGs, can't be replaced as a whole, but its pictures can
  const canReplace = $derived(app.canEdit && (d.archive === 'ZZZZ.dat' || d.archive === 'added') && app.entries.get(d.id)?.tag !== 'added:built')
  // the textures of a copy that have a picture of the mod's own
  let own = $state<number[]>([])
  $effect(() => {
    const id = d.id
    void app.version
    if (app.entries.get(id)?.tag !== 'added:copy') { own = []; return }
    api.added(id).then(a => { if (id === d.id) own = a.pictures.map(p => p[0]) }).catch(() => {})
  })
  $effect(() => { if (app.undos) note = null })   // what it says was undone
  // Thumbnails and the big view reload after a change, because the version goes up.
  const img = (n: number) => urls.tex(d.id, n) + '&v=' + app.version

  // main is the part of the page that scrolls
  async function open(n: number) {
    scrollBack = scroller()?.scrollTop ?? 0
    big = n
    await tick()
    bigEl?.scrollIntoView({ block: 'start' })
  }
  async function close() {
    big = null
    await tick()
    const m = scroller()
    if (m) m.scrollTop = scrollBack
  }

  async function restore(n: number) {
    busy = true; note = null
    try {
      await api.restorePicture(d.id, n)
      note = { text: "The game's own picture is back.", bad: false }
      await onchanged()
    } catch (e: any) { note = { text: e.message, bad: true } } finally { busy = false }
  }

  async function replace(n: number, f: File | null) {
    if (!f) return
    busy = true; note = { text: 'encoding…', bad: false }
    try {
      const fd = new FormData(); fd.append('file', f)
      const r = await api.replaceTexture(d.id, n, fd, keepSize)
      const t = r.texture
      // a size change is said in plain words; the format facts wait in the tooltip
      let size = ''
      if (t.resized) {
        const smaller = t.width * t.height < t.source_width * t.source_height
        size = smaller
          ? ` Your picture was made smaller to fit: ${t.source_width}×${t.source_height} to ${t.width}×${t.height}.${keepSize ? '' : ' Tick "keep the PNG\'s size" to use it as it is.'}`
          : ` Your picture was made larger to fit: ${t.source_width}×${t.source_height} to ${t.width}×${t.height}.`
      }
      const facts = [t.fmt]
      if (t.levels > 1) facts.push(`${t.levels} mip levels`)
      if (t.palette) facts.push(`${t.palette}-colour palette`)
      if (!r.path && !r.in_place) facts.push('file rebuilt and appended to ZZZZ.dat')
      if (t.truncated) facts.push(`the last ${t.truncated} bytes of the encoding did not fit the room the file reserves and were dropped`)
      note = {
        text: `Replaced.${size}${r.path ? ` Saved to ${r.path}.` : ''}${d.archive === 'added' ? '' : ' The original file is backed up.'}`,
        bad: false,
        detail: `Texture #${n}: ${facts.join(', ')}.`,
      }
      const others = await app.withOthers(d.id, d.copies ?? [], onchanged)
      if (note) note.text += others
    } catch (e: any) { note = { text: e.message, bad: true } } finally { busy = false }
  }
</script>

{#if cur}
  <div class="big" bind:this={bigEl}>
    <div class="row">
      <button onclick={close}>← All textures</button>
      <span class="dim">#{cur.n} · {cur.width}×{cur.height} {cur.fmt}</span>
      <a class="btn" href={urls.tex(d.id, cur.n)} download={(d.dolphin_names[cur.n] ?? `texture_${cur.n}`) + '.png'} title="saved under Dolphin's dump name">Download PNG</a>
      <code class="dim" style="font-size:11px">{d.dolphin_names[cur.n]}.png</code>
      {#if canReplace}
        <label class="btn">Replace with PNG… <input type="file" accept="image/png,.png" hidden disabled={busy} onchange={e => { const el = e.target as HTMLInputElement; replace(cur.n, el.files?.[0] ?? null); el.value = '' }}></label>
        {#if own.includes(cur.n)}<button class="danger" disabled={busy} onclick={() => restore(cur.n)}>Restore original</button>{/if}
      {/if}
    </div>
    {#if note}<div class="small {note.bad ? 'warn' : note.text === 'encoding…' ? 'dim' : 'ok'}" style="margin-top:6px" title={note.detail ?? ''}>{note.text}</div>{/if}
    {#if canReplace}
      <div class="dim small" style="margin-top:4px">The PNG is converted to this texture's format ({cur.fmt}) {#if keepSize}at the PNG's own size; the file is rebuilt around it{:else}and resampled to {cur.width}×{cur.height} to fit in place{/if}.
        <label style="margin-left:8px"><input type="checkbox" bind:checked={keepSize}> keep the PNG's size</label></div>
    {/if}
    <div class="checker" style="margin-top:8px;display:inline-block"><img src={img(cur.n)} alt="" style="max-width:100%;image-rendering:pixelated"></div>
  </div>
{:else}
  <div class="texgrid">
    {#each d.textures as t}
      <button class="tex" onclick={() => open(t.n)}>
        <div class="checker"><img loading="lazy" src={img(t.n)} alt="" style="max-width:128px;max-height:128px"></div>
        <span class="dim">{t.width}×{t.height} {t.fmt}</span>
      </button>
    {/each}
  </div>
{/if}

<style>
  .texgrid { display: flex; flex-wrap: wrap; gap: 8px; }
  .tex { display: flex; flex-direction: column; align-items: center; gap: 3px; padding: 6px; background: var(--panel); }
  .tex .checker { display: inline-block; }
  .big { scroll-margin-top: 56px; }   /* clear of the tabs that stay at the top of a character's page */
  .big .row { margin-bottom: 2px; }
</style>
