<script lang="ts">
  // Build (a decomp folder: compiles it and writes the ISO), Make ISO (an extracted game) and
  // Play (Dolphin/Rio on the game).
  import { api, native, pollJob, type Job } from './api'
  import { app } from './state.svelte'
  import { mayGo, BUILD, MAKE_ISO, PLAY } from './unsaved.svelte'
  import MovedNotice from './MovedNotice.svelte'
  import StopJob from './StopJob.svelte'

  let job = $state<Job | null>(null)
  let open = $state(false)
  let playMsg = $state('')
  let playBad = $state(false)   // the message is an error, or a warning: it stays until dismissed
  let logEl = $state<HTMLPreElement>()

  const building = $derived(job?.state === 'running')

  async function build() {
    if (!(await mayGo(BUILD))) return
    open = true
    playMsg = ''
    try {
      const { job: id } = await api.build()
      job = await pollJob(id, api.job, j => (job = j))
    } catch (e: any) {
      job = { id: '', state: 'error', progress: 0, error: e.message, log: job?.log }
    }
    // added files the build makes are new now, also when it failed after making them
    if ([...app.entries.values()].some(e => e.tag === 'added:built')) {
      await api.refreshAdded().then(() => app.edited()).catch(() => {})
    }
  }

  // the ISO of an extracted game
  let iso = $state<Job | null>(null)
  let isoOpen = $state(false)
  async function makeIso() {
    if (!(await mayGo(MAKE_ISO))) return
    playMsg = ''; playBad = false
    try {
      const path = await native()?.save_iso()
      if (!path) return
      const { job: id } = await api.makeIso(/\.iso$/i.test(path) ? path : path + '.iso')
      isoOpen = true
      iso = await pollJob(id, api.job, j => (iso = j))
    } catch (e: any) { playMsg = e.message; playBad = true }
  }

  async function play(made = false) {
    if (!made && !(await mayGo(PLAY))) return
    playMsg = ''; playBad = false
    try {
      const r = await api.play(made)
      playMsg = `Started ${r.emulator.split(/[\\/]/).pop()} on ${r.target.split(/[\\/]/).pop()}`
      if (r.stale) {
        // the ISO still starts, but without the last changes
        playMsg += '. This ISO is older than your last change. Build to include it.'
        playBad = true
      } else if (r.without_edits) {
        playMsg += '. This is the original disc, without your changes: your folder has only part of the game. Make an ISO to play them.'
        playBad = true
      } else {
        setTimeout(() => { if (!playBad) playMsg = '' }, 6000)
      }
    } catch (e: any) {
      playMsg = e.message
      playBad = true
    }
  }
  function dismiss() { playMsg = ''; playBad = false }

  $effect(() => {
    job?.log?.length
    if (logEl) logEl.scrollTop = logEl.scrollHeight
  })
</script>

{#if app.game?.ok}
  {#if app.game.project}
    <button disabled={building} onclick={build} title="compile the decomp folder and write its ISO">
      {building ? 'Building…' : 'Build'}
    </button>
  {/if}
  {#if app.game.writable && !app.game.project}
    <button disabled={iso?.state === 'running'} onclick={makeIso} title="write the game with your changes to an ISO, to play it outside the editor">{iso?.state === 'running' ? 'Making ISO…' : 'Make ISO…'}</button>
  {/if}
  <button onclick={() => play()} title={app.game.project ? 'start the built ISO in Dolphin/Rio' : 'start the game in Dolphin/Rio'}>Play</button>
  {#if job && !open}
    <button class:warn={job.state === 'error'} onclick={() => (open = true)}>
      {job.state === 'running' ? 'build log' : job.state === 'done' ? 'built' : job.state === 'stopped' ? 'build stopped' : 'build failed'}
    </button>
  {/if}
  {#if playMsg}
    <span class="msg" class:warn={playBad} class:dim={!playBad}>{playMsg}</span>
    {#if playBad}<button class="close" onclick={dismiss} title="hide this message" aria-label="hide this message">✕</button>{/if}
  {/if}
{/if}

{#if isoOpen && iso}
  <div class="buildlog">
    <div class="head">
      <b>ISO</b>
      {#if iso.state === 'running'}<span class="bar"><i style="width:{Math.round(iso.progress * 100)}%"></i></span> {Math.round(iso.progress * 100)}% <StopJob job={iso} />
      {:else if iso.state === 'done'}<span class="ok" title={iso.result?.iso}>Saved {iso.result?.iso}</span>
        <button class="primary" onclick={() => play(true)}>Play it</button>
      {:else if iso.state === 'stopped'}<span class="dim">Stopped. No ISO was saved.</span>
      {:else}<span class="warn">The ISO was not saved</span>{/if}
      <button class="close" onclick={() => (isoOpen = false)} title={iso.state === 'running' ? 'hide (the ISO is still being written)' : 'hide'}>✕</button>
    </div>
    {#if iso.state === 'error'}<div class="err">{iso.error}</div>{/if}
    {#if iso.state === 'done'}<div class="after"><MovedNotice /></div>{/if}
  </div>
{/if}

{#if open && job}
  <div class="buildlog">
    <div class="head">
      <b>Build</b>
      {#if job.state === 'running'}<span class="dim">{job.note}</span><StopJob {job} />
      {:else if job.state === 'done'}<span class="ok">Built {job.result?.iso}</span>
        <button class="primary" onclick={() => play()}>Play</button>
      {:else if job.state === 'stopped'}<span class="dim">Build stopped. The last ISO is unchanged.</span>
      {:else}<span class="warn">Build failed</span>{/if}
      <button class="close" onclick={() => (open = false)} title="hide (the build keeps running)">✕</button>
    </div>
    {#if job.state === 'error'}<div class="err">{job.error}</div>{/if}
    <pre bind:this={logEl}>{(job.log ?? []).join('\n')}</pre>
    {#if job.state === 'done'}<div class="after"><MovedNotice /></div>{/if}
  </div>
{/if}

<style>
  .msg { font-size: 12px; max-width: 340px; overflow: hidden; text-overflow: ellipsis; }
  .err { padding: 8px 10px; color: var(--warn); white-space: pre-wrap; overflow-wrap: anywhere; user-select: text; font-size: 13px; max-height: 30vh; overflow: auto; border-bottom: 1px solid var(--line); }
  .buildlog { position: fixed; right: 16px; top: 52px; width: min(760px, calc(100vw - 32px)); max-height: 60vh; display: flex; flex-direction: column;
    background: var(--panel); border: 1px solid var(--line); border-radius: var(--radius); box-shadow: 0 8px 30px #0008; z-index: 50; white-space: normal; }
  .head { display: flex; gap: 10px; align-items: center; padding: 8px 10px; border-bottom: 1px solid var(--line); }
  .head span { flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 13px; }
  .after { padding: 0 10px; }
  .close { margin-left: auto; background: none; border: none; color: var(--dim); cursor: pointer; }
  pre { margin: 0; padding: 8px 10px; overflow: auto; font-size: 12px; line-height: 1.35; flex: 1; min-height: 120px; white-space: pre-wrap; }
</style>
