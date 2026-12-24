<script lang="ts">
  import { kb, hex, type EntryDetail } from './api'
  import { app } from './state.svelte'
  import { to } from './router.svelte'
  import DataView from './DataView.svelte'
  import FileHex from './FileHex.svelte'

  let { d, showData }: { d: EntryDetail; showData: boolean } = $props()

  let sub = $state<'info' | 'data' | 'hex'>('info')

  // Notes on what the analysis found about the file's bytes.
  function tagText(tag: string): string {
    const t = tag.split(':')
    if (t[0] === 'animsrc') return 'animation source bank, not referenced by the game (sequence names kept)'
    if (t[0] === 'names') return 'sequence names come from an unreferenced source bank'
    if (t[0] === 'mirror') return 'part of an earlier, unreferenced copy of the character data chunk'
    if (t[0] === 'proto') return 'prototype animation library, not referenced by the game'
    if (t[0] === '50hz') return 'used when the game runs at 50 Hz'
    if (t[0] === 'leftover') return 'unreferenced leftover data'
    return tag
  }

  // The files just before and after this one in ZZZZ.dat, for walking the archive in order.
  const neighbours = $derived.by(() => {
    if (d.archive !== 'ZZZZ.dat') return { prev: null, next: null }
    const list = [...app.entries.values()].filter(e => e.archive === 'ZZZZ.dat').sort((a, b) => a.offset - b.offset)
    const i = list.findIndex(e => e.id === d.id)
    return { prev: list[i - 1] ?? null, next: list[i + 1] ?? null }
  })
</script>

<div class="row subtabs">
  <button class:on={sub === 'info'} onclick={() => (sub = 'info')}>Info</button>
  {#if showData}<button class:on={sub === 'data'} onclick={() => (sub = 'data')} title="the bytes laid out as a table">Data</button>{/if}
  <button class:on={sub === 'hex'} onclick={() => (sub = 'hex')}>Hex</button>
</div>

{#if sub === 'info'}
  <table>
    <tbody>
      {#if d.path}<tr><th>Path</th><td><code>{d.path}</code></td></tr>{/if}
      <tr>
        <th>Archive</th>
        <td>{d.archive} at {hex(d.offset)}
          {#if neighbours.prev || neighbours.next}<span class="dim"> · next to</span>
            {#if neighbours.prev}<a href={to('file', neighbours.prev.id)} title={hex(neighbours.prev.offset)}>← {app.nameOf(neighbours.prev)}</a>{/if}
            {#if neighbours.prev && neighbours.next}<span class="dim"> · </span>{/if}
            {#if neighbours.next}<a href={to('file', neighbours.next.id)} title={hex(neighbours.next.offset)}>{app.nameOf(neighbours.next)} →</a>{/if}
          {/if}
        </td>
      </tr>
      <tr><th>Size</th><td>{kb(d.size)} ({hex(d.size)}), {d.compressed ? `compressed to ${kb(d.disc_size)}` : 'stored uncompressed'}</td></tr>
      {#if d.refs.length}<tr><th>Referenced by</th><td>{#each d.refs as r}<div><code>{r}</code></div>{/each}</td></tr>{/if}
      {#if d.known}<tr><th>Known name</th><td>{d.known}</td></tr>{/if}
      {#if d.names.length}<tr><th>Embedded names</th><td>{d.names.join(', ')}</td></tr>{/if}
      {#if d.tag}<tr><th>Analysis</th><td>{tagText(d.tag)}{#if d.twin >= 0} · <a href={to('file', d.twin)}>{d.tag.startsWith('animsrc') ? 'names the shipped bank' : d.tag === '50hz' ? 'at 60 Hz it uses' : 'identical to'} file {d.twin}</a>{/if}</td></tr>{/if}
      {#if d.hvqm4}<tr><th>Movie</th><td>{d.hvqm4.width}×{d.hvqm4.height}, {d.hvqm4.video_frames} frames at {d.hvqm4.fps} fps, audio {d.hvqm4.audio_hz} Hz</td></tr>{/if}
      <tr><th>Export name</th><td>{d.file_name}</td></tr>
    </tbody>
  </table>
  {#if d.sections.length}
    <h3 style="margin-top:14px">Sections</h3>
    <table>
      <thead><tr><th>#</th><th>offset</th><th>size</th><th>type</th><th>contents</th></tr></thead>
      <tbody>
        {#each d.sections as s}
          <tr><td>{s.index}</td><td>{hex(s.offset)}</td><td>{kb(s.size)}</td><td>{hex(s.magic)}</td><td>{s.kind}{s.ntex ? ` (${s.ntex} textures)` : ''}</td></tr>
        {/each}
      </tbody>
    </table>
  {/if}
{:else if sub === 'data'}
  <DataView entry={d.id} size={d.size} />
{:else}
  <FileHex id={d.id} size={d.size} />
{/if}

<style>
  .subtabs { margin: 8px 0 12px; gap: 4px; }
  .subtabs > button { background: none; border: none; border-bottom: 2px solid transparent; color: var(--dim); border-radius: 0; }
  .subtabs > button.on { color: var(--fg); border-bottom-color: var(--acc); }
</style>
