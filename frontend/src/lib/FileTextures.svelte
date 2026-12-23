<script lang="ts">
  import { api, urls, type EntryDetail } from './api'
  import { app } from './state.svelte'

  let { d, onchanged }: { d: EntryDetail; onchanged: () => Promise<void> } = $props()

  type Note = { text: string; bad: boolean }
  let big = $state<number | null>(null)     // the texture number open in full size
  let note = $state<Note | null>(null)
  let busy = $state(false)
  let keepSize = $state(false)              // keep the PNG's own size and rebuild the file around it
  let scrollBack = 0

  const cur = $derived(big === null ? null : d.textures.find(t => t.n === big) ?? null)
  const canReplace = $derived(app.canEditFile(d.id) && (d.archive === 'ZZZZ.dat' || d.archive === 'added'))
  // Thumbnails and the big view reload after a change, because the version goes up.
  const img = (n: number) => urls.tex(d.id, n) + '&v=' + app.version

  function open(n: number) { scrollBack = window.scrollY; big = n; window.scrollTo({ top: 0 }) }
  function close() { big = null; window.scrollTo({ top: scrollBack }) }

  async function replace(n: number, f: File | null) {
    if (!f) return
    busy = true; note = { text: 'encoding…', bad: false }
    try {
      const fd = new FormData(); fd.append('file', f)
      const r = await api.replaceTexture(d.id, n, fd, keepSize)
      const t = r.texture
      note = {
        text: `Replaced texture #${n} (${t.width}×${t.height} ${t.fmt}${t.levels > 1 ? `, ${t.levels} mip levels` : ''}${t.resized ? `, resized from ${t.source_width}×${t.source_height}` : ''}${r.path ? `, saved to ${r.path}` : !r.in_place ? ', file rebuilt and appended to ZZZZ.dat' : ''}${t.palette ? `, ${t.palette}-colour palette` : ''}${t.truncated ? `; the last ${t.truncated} bytes of the encoding did not fit the room the file reserves and were dropped` : ''}).${d.archive === 'added' ? '' : ' The original file is backed up.'}`,
        bad: false,
      }
      await onchanged()
    } catch (e: any) { note = { text: e.message, bad: true } } finally { busy = false }
  }
</script>

{#if cur}
  <div class="big">
    <div class="row">
      <button onclick={close}>← All textures</button>
      <span class="dim">#{cur.n} · {cur.width}×{cur.height} {cur.fmt}</span>
      <a class="btn" href={urls.tex(d.id, cur.n)} download={(d.dolphin_names[cur.n] ?? `texture_${cur.n}`) + '.png'} title="saved under Dolphin's dump name">Download PNG</a>
      <code class="dim" style="font-size:11px">{d.dolphin_names[cur.n]}.png</code>
      {#if canReplace}
        <label class="btn">Replace with PNG… <input type="file" accept="image/png,.png" hidden disabled={busy} onchange={e => { const el = e.target as HTMLInputElement; replace(cur.n, el.files?.[0] ?? null); el.value = '' }}></label>
      {/if}
    </div>
    {#if note}<div class="small {note.bad ? 'warn' : note.text === 'encoding…' ? 'dim' : 'ok'}" style="margin-top:6px">{note.text}</div>{/if}
    {#if canReplace}
      <div class="dim small" style="margin-top:4px">The PNG is converted to this texture's format ({cur.fmt}){#if keepSize} at the PNG's own size; the file is rebuilt around it{:else} and resampled to {cur.width}×{cur.height} to fit in place{/if}.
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
  .big .row { margin-bottom: 2px; }
</style>
