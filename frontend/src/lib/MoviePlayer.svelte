<script lang="ts">
  // HVQM4 movie playback: the audio element is the clock; frames are JPEGs
  // fetched by number and drawn on a canvas, a few seconds ahead.
  import { onMount } from 'svelte'
  import { api, urls, pollJob, type Job, type MovieInfo } from './api'
  import { app } from './state.svelte'
  import StopJob from './StopJob.svelte'

  let { entry }: { entry: number } = $props()
  let info = $state<MovieInfo | null>(null)
  let msg = $state('')
  let progress = $state(0)
  let busy = $state(false)
  let encoding = $state(false)
  let job = $state.raw<Job | null>(null)   // the decoding or export that runs now
  let canvas: HTMLCanvasElement
  let audio: HTMLAudioElement
  let frame = $state(0)
  const cache = new Map<number, ImageBitmap>()
  let fetching = new Set<number>()
  let alive = true

  async function load() {
    try { info = await api.movie(entry) } catch (e: any) { msg = e.message }
    if (info?.job) watch(info.job)
    else if (info?.mp4_job) await watchMp4(info.mp4_job)
  }
  async function prepare() {
    busy = true; msg = 'decoding…'
    try {
      const r = await api.prepareMovie(entry)
      if (r.job) await watch(r.job)
      else { info = await api.movie(entry); msg = '' }
    } catch (e: any) { msg = e.message } finally { busy = false }
  }
  async function watch(id: string) {
    busy = true
    try {
      const jb = await pollJob(id, api.job, j => { progress = j.progress; job = j })
      if (jb.state !== 'done') { msg = jb.state === 'stopped' ? '' : jb.error ?? 'failed'; return }
      msg = ''; info = await api.movie(entry)
    } catch (e: any) { msg = e.message } finally { busy = false }
  }
  async function exportFrames() {
    msg = 'exporting…'
    try { const r = await api.exportMovie(entry); msg = `saved ${r.written.length} files to ${r.dest}` } catch (e: any) { msg = e.message }
  }
  // The app saves the file itself. It can be over 1 GB, too much for a download through the page.
  async function saveMp4() {
    encoding = true; progress = 0; msg = ''
    try { await watchMp4((await api.saveMovieMp4(entry)).job) } catch (e: any) { msg = e.message; encoding = false }
  }
  async function watchMp4(id: string) {
    const of = entry
    encoding = true
    try {
      const jb = await pollJob(id, api.job, j => { if (of === entry) { progress = j.progress; job = j } })
      if (of === entry) msg = jb.state === 'stopped' ? 'stopped' : jb.state === 'error' ? jb.error ?? 'failed' : `saved ${jb.result.path}`
    } catch (e: any) { if (of === entry) msg = e.message } finally { if (of === entry) encoding = false }
  }
  const mb = (n: number) => `${(n / 1048576).toFixed(n < 10485760 ? 1 : 0)} MB`
  function ensure(n: number) {
    if (!info?.frames || n < 0 || n >= info.frames || cache.has(n) || fetching.has(n)) return
    fetching.add(n)
    fetch(urls.movieFrame(entry, n) + '?v=' + app.version).then(r => r.blob()).then(createImageBitmap).then(b => { cache.set(n, b); fetching.delete(n) }).catch(() => fetching.delete(n))
  }
  function tick() {
    if (!alive) return
    requestAnimationFrame(tick)
    if (!info?.ready || !info.fps || !audio) return
    const n = Math.min(info.frames! - 1, Math.floor(audio.currentTime * info.fps))
    for (let k = n; k < n + Math.ceil(info.fps * 2); k++) ensure(k)
    for (const k of [...cache.keys()]) if (k < n - 5 || k > n + info.fps * 4) { cache.get(k)?.close(); cache.delete(k) }
    const bmp = cache.get(n) ?? cache.get(n - 1)
    if (bmp && n !== frame) {
      frame = n
      const ctx = canvas.getContext('2d')!
      if (canvas.width !== bmp.width) { canvas.width = bmp.width; canvas.height = bmp.height }
      ctx.drawImage(bmp, 0, 0)
    }
  }
  onMount(() => { tick(); return () => { alive = false; for (const b of cache.values()) b.close() } })
  $effect(() => { entry; for (const b of cache.values()) b.close(); cache.clear(); encoding = false; job = null; frame = -1; info = null; msg = ''; load() })
</script>

{#if !info}
  {#if msg}<p class="warn">{msg}</p>{:else}<div class="dim">loading…</div>{/if}
{:else if !info.ready}
  <div class="card">
      <p class="dim" style="margin:0 0 8px">Movies are decoded once into the cache (a few seconds even for the intro), then play here.</p>
      <div class="row"><button class="primary" onclick={prepare} disabled={busy}>{busy ? `decoding… ${Math.round(progress * 100)}%` : 'Decode movie'}</button>{#if busy && job}<StopJob {job} />{/if}{#if msg}<span class="warn">{msg}</span>{/if}</div>
  </div>
{:else}
  <div class="row" style="margin-bottom:8px">
    <span class="dim">{info.width}×{info.height} · {info.frames} frames · {info.fps?.toFixed(2)} fps · {info.sample_rate} Hz · frame {frame + 1}</span>
    <button onclick={saveMp4} disabled={encoding} title="Saves the movie to your Downloads folder">
      {encoding ? `${info.ffmpeg ? 'encoding' : 'writing'}… ${Math.round(progress * 100)}%` : 'Export MP4'}
    </button>
    {#if encoding && job}<StopJob {job} />{/if}
    <button onclick={exportFrames}>Export frames + WAV</button>
    {#if msg}<span class="dim">{msg}</span>{/if}
  </div>
  {#if !info.ffmpeg}<p class="dim small" style="margin:0 0 8px">ffmpeg was not found, so the MP4 is {info.frames_size ? `about ${mb(info.frames_size)}` : 'large'} of Motion JPEG. VLC opens it, but most other players don't. With ffmpeg installed it is a small H.264 file.</p>{/if}
  <canvas bind:this={canvas} style="width:100%;max-width:{info.width}px;display:block;background:#000;border-radius:6px"></canvas>
  <audio bind:this={audio} controls src={urls.movieAudio(entry) + '?v=' + app.version} style="width:100%;max-width:{info.width}px;margin-top:6px"></audio>
{/if}
