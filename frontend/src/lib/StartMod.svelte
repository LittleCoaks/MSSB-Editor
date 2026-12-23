<script lang="ts">
  // Starts a code mod: a new copy of the decomp, opened, with the disc extracted into it.
  // The page that holds this opens the folder, since opening replaces what it shows.
  import { api, native, pollJob, type Job, type ModTools } from './api'
  import { mayGo, OPEN_GAME } from './unsaved.svelte'
  import { app } from './state.svelte'

  let { open = $bindable(false), started }: { open?: boolean; started: (folder: string, release: string | null, disc: string) => Promise<void> } = $props()

  let tools = $state<ModTools | null>(null)
  let folder = $state('')
  let disc = $state('')
  let fork = $state('')
  let err = $state('')
  let job = $state<Job | null>(null)
  let busy = $state(false)

  $effect(() => { if (open && !tools) look() })
  async function look() {
    try {
      tools = await api.modTools()
      folder ||= tools.folder
      if (app.game?.layout === 'iso') disc ||= app.game.setting ?? ''
    } catch (e: any) { err = e.message }
  }
  async function pickFolder() {
    const p = await native()?.pick_folder()
    if (!p) return
    // the folder that was there gets the mod's folder in it
    const name = folder.replace(/[\\/]+$/, '').split(/[\\/]/).pop() || 'mssb-mod'
    folder = p.replace(/[\\/]+$/, '') + (p.includes('\\') ? '\\' : '/') + name
  }
  async function pickDisc() { disc = (await native()?.pick_iso()) ?? disc }

  async function start() {
    if (!(await mayGo(OPEN_GAME))) return
    busy = true; err = ''; job = null
    try {
      const { job: id } = await api.startMod(folder, fork, disc)
      job = await pollJob(id, api.job, j => (job = j))
      if (job.state === 'error') { err = job.error ?? 'failed'; return }
      const r = job.result
      job = null; tools = null; folder = ''
      open = false
      await started(r.folder, r.release, disc.trim().replace(/^"|"$/g, ''))
    } catch (e: any) { err = e.message } finally { busy = false }
  }
</script>

<details class="start" bind:open>
  <summary><h2>Start a code mod</h2></summary>
  <div class="card">
    <p class="dim">Makes a new copy of the game's C source, <a href="https://github.com/ProjectRio/mssb-dtk" target="_blank">mssb-dtk</a>, for you to change. It is about 60 MB, and 500 MB more with the disc extracted.</p>
    <label for="mod-folder">New folder</label>
    <div class="row">
      <input id="mod-folder" type="text" bind:value={folder} disabled={busy}>
      <button onclick={pickFolder} disabled={busy}>Choose where…</button>
    </div>
    <label for="mod-disc">Your disc image</label>
    <div class="row">
      <input id="mod-disc" type="text" bind:value={disc} disabled={busy} placeholder="An unmodified American or Japanese copy">
      <button onclick={pickDisc} disabled={busy}>Choose disc image…</button>
    </div>
    <details class="fork">
      <summary>I have a fork on GitHub</summary>
      <p class="dim small">With a <a href="https://github.com/ProjectRio/mssb-dtk/fork" target="_blank">fork</a> you can put your mod online and share it. Give its address, and the copy is made from it.</p>
      <input type="text" bind:value={fork} disabled={busy} placeholder="https://github.com/you/mssb-dtk" aria-label="address of your fork">
    </details>

    {#if tools}
      {#if !tools.python}
        <p class="warn">Building the game needs Python, which wasn't found. Install it from <a href="https://www.python.org/downloads/" target="_blank">python.org</a>, and on Windows tick "Add python.exe to PATH". Then run <code>pip install ninja</code>. You can start the mod before that.</p>
      {:else if !tools.ninja}
        <p class="warn">Building the game needs ninja, which wasn't found. Run <code>pip install ninja</code> in a terminal. You can start the mod before that.</p>
      {/if}
      {#if !tools.git}
        <p class="dim">git wasn't found, so the copy is a plain download. With <a href="https://git-scm.com/" target="_blank">git</a> it keeps the source's history, and you can take in later changes to it.</p>
      {/if}
    {/if}

    <div class="row">
      <button class="primary" onclick={start} disabled={busy || !folder.trim()}>Start the mod</button>
      {#if job?.state === 'running'}<span class="dim note">{job.note || 'working…'}</span>{/if}
    </div>
    {#if err}<p class="warn">{err}</p>{/if}
  </div>
</details>

<style>
  .start { margin: 12px 0; }
  .start > summary { cursor: pointer; color: var(--dim); margin: 4px 0 8px; }
  .start > summary h2 { display: inline; margin: 0; font-size: 15px; }
  .card { display: grid; gap: 8px; }
  .card p { margin: 0; }
  label { color: var(--dim); font-size: 13px; }
  .row input { flex: 1; min-width: 260px; }
  .fork > summary { cursor: pointer; color: var(--dim); }
  .fork p { margin: 6px 0; }
  .fork input { width: 100%; box-sizing: border-box; }
  .note { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; max-width: 60%; }
</style>
