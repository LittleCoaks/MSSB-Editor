<script lang="ts">
  import { tick } from 'svelte'
  import { urls, type EntryDetail } from './api'
  import SongImport from './SongImport.svelte'
  import { app } from './state.svelte'

  let { d, canReplace = false, onchanged = async () => {} }: { d: EntryDetail; canReplace?: boolean; onchanged?: () => Promise<void> } = $props()
  let importing = $state<number | null>(null)

  let songPlayer: HTMLAudioElement | undefined = $state()
  let songPlaying = $state<number | null>(null)   // -1 = a layered mix
  let songMsg = $state('')
  let layer = $state<number[]>([])                // songs ticked to layer
  let layerPlaying = $state<number[]>([])
  let loopLayer = $state(false)
  const named = $derived(d.songs.some(s => s.name))
  const title = (n: number) => d.songs[n]?.name ?? `Song ${n + 1}`

  function playSong(n: number) {
    if (songPlaying === n) { songPlayer?.pause(); songPlaying = null; return }
    songPlaying = n; songMsg = 'rendering…'
    tick().then(() => { if (songPlayer) { songPlayer.src = urls.songWav(d.id, n) + `?v=${app.version}`; songPlayer.load(); songPlayer.play().catch(() => (songMsg = 'could not play')) } })
  }
  function toggleLayer(n: number, on: boolean) { layer = on ? [...layer, n].sort((a, b) => a - b) : layer.filter(x => x !== n) }
  function playLayer(ns: number[]) {
    if (!ns.length) return
    layerPlaying = ns; songPlaying = -1; songMsg = 'rendering…'
    tick().then(() => { if (songPlayer) { songPlayer.src = urls.songMix(d.id, ns, loopLayer ? 3 : 1); songPlayer.load(); songPlayer.play().catch(() => (songMsg = 'could not play')) } })
  }
</script>

<p class="dim" style="margin-top:0">Short songs that the game plays from notes, with its own instruments. Play and WAV sound as they do in the game, with its instruments and reverb. A song that repeats plays its loop twice and then fades. The kit has all you need to change a song in a music program: its MIDI file, the game's instruments and a Read me. MIDI is the notes alone. Its instrument numbers are the game's own, so another player picks other sounds.</p>
<table>
  <thead><tr><th></th><th>#</th>{#if named}<th>played at</th>{/if}<th>tempo</th><th>length</th><th>tracks</th><th>notes</th><th>channels</th><th></th><th></th></tr></thead>
  <tbody>
    {#each d.songs as s}
      <tr>
        <td><input type="checkbox" checked={layer.includes(s.n)} onchange={e => toggleLayer(s.n, (e.target as HTMLInputElement).checked)} title="layer this song"></td>
        <td>{s.n + 1}</td>
        {#if named}<td>{s.name ?? ''}</td>{/if}
        <td>{s.bpm} bpm{s.tempo > 1 ? ` (${s.tempo} changes)` : ''}</td>
        <td>{s.seconds} s</td>
        <td>{s.tracks}</td>
        <td>{s.notes}</td>
        <td class="dim">{s.channels.map(c => c + 1).join(', ')}</td>
        <td><button onclick={() => playSong(s.n)} title="render and play">{songPlaying === s.n ? '⏹' : '▶'}</button></td>
        <td style="white-space:nowrap"><a href={urls.songKit(d.id, s.n)}>Kit</a> · <a href={urls.midi(d.id, s.n)}>MIDI</a> · <a href={urls.songWav(d.id, s.n) + '?download=1'}>WAV</a>{#if canReplace}<button style="margin-left:10px" onclick={() => (importing = importing === s.n ? null : s.n)}>Import MIDI…</button>{/if}</td>
      </tr>
      {#if importing === s.n}
        <tr><td colspan={named ? 10 : 9}>{#key `${d.id}/${s.n}`}<SongImport id={d.id} n={s.n} title={title(s.n)} copies={d.copies ?? []} {onchanged} onclose={() => (importing = null)} />{/key}</td></tr>
      {/if}
    {/each}
  </tbody>
</table>
<div class="row" style="margin-top:10px">
  <span class="dim">Layer:</span>
  <button onclick={() => playLayer(layer)} disabled={layer.length < 2}>Play ticked together{layer.length ? ` (${layer.map(n => n + 1).join(' + ')})` : ''}</button>
  <label class="dim"><input type="checkbox" bind:checked={loopLayer}> repeat 3×</label>
  {#if layer.length}<a href={urls.songMix(d.id, layer, loopLayer ? 3 : 1) + '&download=1'}>download mix</a>{/if}
</div>
{#if songPlaying !== null}
  <div class="card" style="margin-top:8px">
    <div class="row"><b>{songPlaying >= 0 ? title(songPlaying) : `Songs ${layerPlaying.map(n => n + 1).join(' + ')} layered`}</b> <span class="dim">{songMsg}</span></div>
    <audio controls bind:this={songPlayer} style="width:100%;margin-top:6px" onended={() => (songPlaying = null)} oncanplay={() => (songMsg = '')}></audio>
  </div>
{/if}
