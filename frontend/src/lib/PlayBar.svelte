<script lang="ts">
  // Build (a decomp folder: compiles it and writes the ISO) and Play (Dolphin/Rio on the game).
  import { api, pollJob, type Job } from './api'
  import { app } from './state.svelte'
  import { mayGo, BUILD, PLAY } from './unsaved.svelte'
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

  async function play() {
    if (!(await mayGo(PLAY))) return
    playMsg = ''; playBad = false
    try {
      const r = await api.play()
      playMsg = `Started ${r.emulator.split(/[\\/]/).pop()} on ${r.target.split(/[\\/]/).pop()}`
      if (r.stale) {
        // the ISO still starts, but without the last changes
        playMsg += '. This ISO is older than your last change. Build to include it.'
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
  <button onclick={play} title={app.game.project ? 'start the built ISO in Dolphin/Rio' : 'start the game in Dolphin/Rio'}>Play</button>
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

{#if open && job}
  <div class="buildlog">
    <div class="head">
      <b>Build</b>
      {#if job.state === 'running'}<span class="dim">{job.note}</span><StopJob {job} />
      {:else if job.state === 'done'}<span class="ok">Built {job.result?.iso}</span>
        <button class="primary" onclick={play}>Play</button>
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
