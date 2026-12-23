<script lang="ts">
  // Build (a decomp folder: compiles it and writes the ISO) and Play (Dolphin/Rio on the game).
  import { api, pollJob, type Job } from './api'
  import { app } from './state.svelte'
  import { mayGo, BUILD, PLAY } from './unsaved.svelte'
  import MovedNotice from './MovedNotice.svelte'

  let job = $state<Job | null>(null)
  let open = $state(false)
  let playMsg = $state('')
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
  }

  async function play() {
    if (!(await mayGo(PLAY))) return
    playMsg = ''
    try {
      const r = await api.play()
      playMsg = `Started ${r.emulator.split(/[\\/]/).pop()} on ${r.target.split(/[\\/]/).pop()}`
    } catch (e: any) {
      playMsg = e.message
    }
    setTimeout(() => (playMsg = ''), 6000)
  }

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
      {job.state === 'running' ? 'build log' : job.state === 'done' ? 'built' : 'build failed'}
    </button>
  {/if}
  {#if playMsg}<span class="dim msg">{playMsg}</span>{/if}
{/if}

{#if open && job}
  <div class="buildlog">
    <div class="head">
      <b>Build</b>
      {#if job.state === 'running'}<span class="dim">{job.note}</span>
      {:else if job.state === 'done'}<span class="ok">Built {job.result?.iso}</span>
        <button class="primary" onclick={play}>Play</button>
      {:else}<span class="warn">{job.error}</span>{/if}
      <button class="close" onclick={() => (open = false)} title="hide (the build keeps running)">✕</button>
    </div>
    <pre bind:this={logEl}>{(job.log ?? []).join('\n')}</pre>
    {#if job.state === 'done'}<div class="after"><MovedNotice /></div>{/if}
  </div>
{/if}

<style>
  .msg { font-size: 12px; max-width: 340px; overflow: hidden; text-overflow: ellipsis; }
  .buildlog { position: fixed; right: 16px; top: 52px; width: min(760px, calc(100vw - 32px)); max-height: 60vh; display: flex; flex-direction: column;
    background: var(--panel); border: 1px solid var(--line); border-radius: var(--radius); box-shadow: 0 8px 30px #0008; z-index: 50; white-space: normal; }
  .head { display: flex; gap: 10px; align-items: center; padding: 8px 10px; border-bottom: 1px solid var(--line); }
  .head span { flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 13px; }
  .after { padding: 0 10px; }
  .close { margin-left: auto; background: none; border: none; color: var(--dim); cursor: pointer; }
  pre { margin: 0; padding: 8px 10px; overflow: auto; font-size: 12px; line-height: 1.35; flex: 1; min-height: 120px; white-space: pre-wrap; }
</style>
