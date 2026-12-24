<script lang="ts">
  import { onMount } from 'svelte'
  import { app } from './state.svelte'
  import StartMod from './StartMod.svelte'
  import { to } from './router.svelte'
  import StopJob from './StopJob.svelte'
  import { mayGo, OPEN_GAME, EXTRACT, SWITCH_RELEASE } from './unsaved.svelte'
  import { api, native, onDropPaths, kb, pollJob, type EmulatorState, type FsListing, type Job } from './api'

  // updates
  let updBusy = $state(false)
  let updMsg = $state('')
  let updJob = $state<Job | null>(null)
  async function checkNow() {
    updBusy = true; updMsg = ''
    try { await app.checkUpdates(true); const st = app.update?.status; if (st && !st.available && !st.error && st.latest) updMsg = 'You have the newest version.' }
    finally { updBusy = false }
  }
  async function setAuto(on: boolean) {
    try { const r = await api.updateSettings(on); if (app.update) app.update = { ...app.update, check_updates: r.check_updates } } catch (e: any) { updMsg = e.message }
  }
  async function install() {
    updBusy = true; updMsg = 'downloading…'
    try {
      const { job } = await api.installUpdate()
      const done = await pollJob(job, api.job, j => (updJob = j))
      updMsg = done.state === 'error' ? done.error ?? 'failed' : done.state === 'stopped' ? 'Stopped. Nothing was installed.' : (done.result?.message ?? 'done')
    } catch (e: any) { updMsg = e.message } finally { updBusy = false }
  }
  const status = $derived(app.update?.status ?? null)
  // on Linux the file is only downloaded
  const opensInstaller = $derived(/\.(exe|msi|dmg)$/i.test(status?.asset?.name ?? ''))

  let path = $state('')
  let msg = $state('')
  let busy = $state(false)
  let over = $state(false)
  let fs = $state<FsListing | null>(null)
  let dump = $state<Job | null>(null)
  let indexJob = $state<Job | null>(null)
  const g = $derived(app.game)
  // no game open, and nothing wrong to report: the first-run page
  const noGame = $derived(!g?.ok && (!g?.problem || g.problem === 'no game selected'))

  async function buildIndex() {
    try {
      const { job } = await api.indexGame()
      indexJob = await pollJob(job, api.job, j => (indexJob = j))
      if (indexJob.state === 'done') await app.refresh()
    } catch (e: any) { msg = e.message; indexJob = null }
  }

  async function use(p: string) {
    if (!p || !(await mayGo(OPEN_GAME))) return
    busy = true; msg = 'checking…'
    try {
      await api.setGame(p)
      msg = ''
      await app.refresh()
    } catch (e: any) { msg = e.message } finally { busy = false }
  }
  async function browse(p: string) {
    try { fs = await api.fs(p) } catch (e: any) { msg = e.message }
  }
  function join(dir: string, name: string) { return !dir ? name : (dir.endsWith('\\') || dir.endsWith('/') ? dir + name : dir + '/' + name) }
  async function pick(kind: 'iso' | 'folder') {
    const n = native()
    if (!n) { msg = 'File dialogs are not available here. Use the explorer below or type the path.'; return }
    const p = kind === 'iso' ? await n.pick_iso() : await n.pick_folder()
    if (p) use(p)
  }
  function drop(e: DragEvent) { e.preventDefault(); over = false }
  onMount(() => onDropPaths(ps => { if (ps.length) use(ps[0]) }, on => (over = on)))
  async function extract(only: string) {
    if (!(await mayGo(EXTRACT))) return
    try {
      const { job } = await api.dumpGame(only)
      dump = await pollJob(job, api.job, j => (dump = j))
      if (dump.state === 'done') await app.refresh()
    } catch (e: any) { msg = e.message }
  }
  // the disc a copy of mssb-dtk takes its files from
  let discPath = $state('')
  let discMsg = $state('')
  let discJob = $state<Job | null>(null)
  async function extractDisc(p: string) {
    if (!p || !(await mayGo(EXTRACT))) return
    discPath = p; discMsg = ''
    try {
      const { job } = await api.extractDisc(p)
      discJob = await pollJob(job, api.job, j => (discJob = j))
      if (discJob.state === 'done') await app.refresh()
    } catch (e: any) { discMsg = e.message }
  }
  async function pickDisc() {
    const n = native()
    if (!n) { discMsg = 'File dialogs are not available here. Type the path.'; return }
    const p = await n.pick_iso()
    if (p) extractDisc(p)
  }
  // a new decomp folder: open it, and extract the disc into it
  let starting = $state(false)
  async function started(folder: string, rel: string | null, disc: string) {
    path = folder
    // this page stays while the game opens only when it is the settings page
    location.hash = to('settings')
    discJob = null; discMsg = ''
    const now = await api.setGame(folder)
    if (rel && rel !== now.release) await api.setRelease(rel)
    await app.refresh()
    if (disc) await extractDisc(disc)
  }
  // which release a decomp folder is open as
  let relMsg = $state('')
  let relBusy = $state(false)
  async function setRelease(key: string) {
    if (!(await mayGo(SWITCH_RELEASE))) return
    relBusy = true; relMsg = ''
    try { await api.setRelease(key); discJob = null; await app.refresh() } catch (e: any) { relMsg = e.message } finally { relBusy = false }
  }
  const release = $derived(g?.releases?.find(r => r.key === g.release))
  // the emulator Play starts
  let emu = $state<EmulatorState | null>(null)
  let emuPath = $state('')
  let emuMsg = $state('')
  async function setEmu(p: string) {
    emuMsg = ''
    try { emu = await api.setEmulator(p); emuPath = emu.path ?? '' } catch (e: any) { emuMsg = e.message }
  }
  async function pickEmu() {
    const n = native()
    if (!n) { emuMsg = 'File dialogs are not available here. Type the path.'; return }
    const p = await n.pick_emulator()
    if (p) setEmu(p)
  }
  onMount(async () => {
    try { emu = await api.emulator(); emuPath = emu.path ?? '' } catch {}
  })
  onMount(() => {
    path = g?.setting ?? ''
    const start = g?.setting ? (g.layout === 'iso' ? g.setting.replace(/[\\/][^\\/]*$/, '') : g.setting) : ''
    browse(start)
  })
</script>

{#snippet opener()}
  <div class="drop" class:over ondragover={e => { e.preventDefault(); over = true }} ondragleave={() => (over = false)} ondrop={drop} role="region" aria-label="drop zone">
    <div style="font-size:26px">📀</div>
    {noGame ? 'Drop your game here' : 'Drop your ISO or game folder here'}
    {#if !noGame}<div class="dim" style="font-size:12px;margin-top:4px">or use the buttons below</div>{/if}
  </div>

  {#if !noGame}
    <div class="row" style="margin:12px 0">
      <button onclick={() => pick('iso')}>Browse for ISO…</button>
      <button onclick={() => pick('folder')}>Browse for folder…</button>
    </div>
  {/if}
  <div class="row" style="margin:12px 0">
    <input type="text" bind:value={path} placeholder="…or paste a path" style="min-width:360px;flex:1" onkeydown={e => e.key === 'Enter' && use(path)} aria-label="path to the game">
    <button class="primary" disabled={busy} onclick={() => use(path)}>Use</button>
    {#if msg}<span class="warn">{msg}</span>{/if}
  </div>

  <details class="explorer-wrap">
    <summary>Look through folders here</summary>
    <div class="explorer card">
      <div class="row">
        <button onclick={() => browse(fs?.parent ?? '')} title="up">↑</button>
        <input type="text" value={fs?.path ?? ''} style="flex:1" onkeydown={e => e.key === 'Enter' && browse((e.target as HTMLInputElement).value)}>
        <button onclick={() => fs && use(fs.path)}>{fs?.layout ? `Use this folder (${fs.layout})` : 'Use this folder'}</button>
      </div>
      <ul>
        {#each fs?.dirs ?? [] as d}
          <li tabindex="0" onclick={() => browse(join(fs!.path, d))} onkeydown={e => e.key === 'Enter' && browse(join(fs!.path, d))}><span>📁 {d}</span></li>
        {/each}
        {#each fs?.files ?? [] as f}
          <li class="iso" tabindex="0" onclick={() => use(join(fs!.path, f.name))} onkeydown={e => e.key === 'Enter' && use(join(fs!.path, f.name))}><span>💿 {f.name}</span><span class="dim">{kb(f.size)} · click to use</span></li>
        {/each}
      </ul>
    </div>
  </details>
{/snippet}

{#snippet indexing()}
  {#if indexJob}
    {#if indexJob.state === 'running'}<span class="dim">{indexJob.note || 'working…'}</span> <StopJob job={indexJob} />
    {:else if indexJob.state === 'stopped'}<span class="dim">Stopped. No index was saved.</span>
    {:else if indexJob.state === 'error'}<span class="warn">{indexJob.error}</span>
    {:else}<span class="ok">Done — {indexJob.result?.entries} assets.</span>{/if}
  {/if}
{/snippet}

<div class="page">
{#if noGame}
  <h1>Open your game</h1>
  <p class="dim">The editor works with your own copy of Mario Superstar Baseball.</p>
  <div class="cards">
    <div class="card choice">
      <h2>A disc image</h2>
      <p class="dim">Look at everything, and save models, textures and sounds. To change things, the editor copies the game into a folder first.</p>
      <button class="primary" onclick={() => pick('iso')}>Choose disc image…</button>
    </div>
    <div class="card choice">
      <h2>An extracted game folder</h2>
      <p class="dim">Change textures, sounds, text, music and values, and play the result.</p>
      <button onclick={() => pick('folder')}>Choose folder…</button>
    </div>
    <div class="card choice">
      <h2>A decomp folder</h2>
      <p class="dim">Your copy of <a href="https://github.com/ProjectRio/mssb-dtk" target="_blank">mssb-dtk</a>. Change the game's code too, and build an ISO.</p>
      <div class="row">
        <button onclick={() => pick('folder')}>Choose folder…</button>
        <button onclick={() => (starting = true)}>Start a new one…</button>
      </div>
    </div>
  </div>
  <StartMod bind:open={starting} {started} />
  {@render opener()}
{:else}
  <h1>Game and settings</h1>
  <p class="dim">MSSB Editor works with your own copy of Mario Superstar Baseball — the American (GYQE01), European (GYQP01)
    or Japanese (GYQJ01) disc, or either kiosk demo. Give it the <b>disc image</b> (.iso / .gcm), an <b>extracted game folder</b>, or a
    <b>decomp folder</b>: your copy of <a href="https://github.com/ProjectRio/mssb-dtk" target="_blank">mssb-dtk</a>, to change the game's code as well.</p>

  <div class="card current">
    {#if g?.ok}
      <div><b>{g.version_name ?? 'Mario Superstar Baseball'}</b></div>
      <div class="dim">{g.setting}</div>
      <div class="dim">{g.project ? 'Decomp folder' : g.layout === 'iso' ? 'Disc image' : 'Extracted folder'} · {g.entries} assets found</div>
      {#if g.indexed}
        <div style="margin:12px 0"><a class="btn" href={to('home')}>Browse the game</a></div>
      {/if}
      {#if !g.indexed}
        <div class="warn" style="margin-top:8px">
          This version has no asset index yet. Building one reads the whole of ZZZZ.dat once
          (several minutes); after that it is remembered.
        </div>
        <div class="row" style="margin-top:8px">
          <button class="primary" disabled={indexJob?.state === 'running'} onclick={buildIndex}>Build the asset index</button>
          {@render indexing()}
        </div>
      {:else if g.index_stale}
        <div class="warn" style="margin-top:8px">
          The index does not match this copy of the game — it was built from a bigger ZZZZ.dat, or from a
          different version. Rebuild it to be sure of what is where.
        </div>
        <div class="row" style="margin-top:8px">
          <button disabled={indexJob?.state === 'running'} onclick={buildIndex}>Rebuild</button>
          {@render indexing()}
        </div>
      {:else if g.version && g.version !== 'GYQE01' && !g.project}
        <div class="dim">Index built {g.index_built} · community asset names are only known for the American disc.</div>
      {/if}
      {#if g.project}
        <div class="ok">Editing enabled. Replaced files are saved in {g.files_dir}.
          Build (top right) compiles the code and puts everything in an ISO.</div>
        <div class="dim">Changes to the game's code (character clones, tables) are made in the decomp folder's C source.</div>
      {:else if g.writable}
        <div class="ok">Editing enabled — changes go to {g.files_dir}</div>
        {#if !g.edit_ready && g.iso}
          <div class="row" style="margin-top:8px"><span class="dim">Music editing works now. Replacing textures/models/other files also needs ZZZZ.dat and aaaa.dat in the folder (~452 MB):</span>
            <button onclick={() => extract('ZZZZ.dat,aaaa.dat')}>Prepare for editing</button></div>
          {#if dump}
            <div class="row" style="margin-top:8px">
              {#if dump.state === 'running'}<span class="bar"><i style="width:{Math.round(dump.progress * 100)}%"></i></span> {Math.round(dump.progress * 100)}% <StopJob job={dump} />
              {:else if dump.state === 'stopped'}<span class="dim">Stopped. The files copied so far are kept, and starting again goes on from there.</span>
              {:else if dump.state === 'error'}<span class="warn">{dump.error}</span>
              {:else}<span class="ok">Done. File replacement is now enabled.</span>{/if}
            </div>
          {/if}
        {:else if g.edit_ready}
          <div class="ok">File replacement enabled (ZZZZ.dat, aaaa.dat and main.dol are in the folder).</div>
        {/if}
      {:else}
        <div class="warn">View only. To change music or assets, extract the image to a folder:</div>
        <div class="row" style="margin-top:8px">
          <button onclick={() => extract('snd/')}>Extract just what music editing needs (~180 MB)</button>
          <button onclick={() => extract('')}>Extract the whole game (600 MB)</button>
          <span class="dim">→ {g.default_dump}</span>
        </div>
        {#if dump}
          <div class="row" style="margin-top:8px">
            {#if dump.state === 'running'}<span class="bar"><i style="width:{Math.round(dump.progress * 100)}%"></i></span> {Math.round(dump.progress * 100)}% <StopJob job={dump} />
              {:else if dump.state === 'stopped'}<span class="dim">Stopped. The files copied so far are kept, and starting again goes on from there.</span>
            {:else if dump.state === 'error'}<span class="warn">{dump.error}</span>
            {:else}<span class="ok">Done. Editing is now enabled.</span>{/if}
          </div>
        {/if}
      {/if}
    {:else}
      <div class="warn">{g?.problem || g?.error || 'No game selected yet.'}</div>
    {/if}
    {#if g?.project && (g.releases?.length ?? 0) > 1}
      <div class="disc">
        <div class="row">
          <span>Release</span>
          {#each g.releases ?? [] as r}
            <button class:primary={r.key === g.release} aria-pressed={r.key === g.release} disabled={relBusy || discJob?.state === 'running'} onclick={() => r.key !== g.release && setRelease(r.key)}>{r.word} ({r.key}){r.extracted ? '' : ' · needs its disc'}</button>
          {/each}
        </div>
        <div class="dim" style="margin-top:6px">Each release has its own files and its own ISO. They share the C source, so a change there can reach both.</div>
        {#if relMsg}<div class="warn">{relMsg}</div>{/if}
      </div>
    {/if}
    {#if g?.takes_disc}
      <div class="disc">
        <div class="dim">{g.ok ? 'Extract the disc again, if the image moved or the folder was updated. Your edits are kept.' : `It has to be an unmodified copy of the ${release?.word ?? 'American'} release. This takes about 500 MB in the folder, and git ignores it.`}</div>
        <div class="row" style="margin-top:8px">
          <button class:primary={!g.ok} disabled={discJob?.state === 'running'} onclick={pickDisc}>Choose disc image…</button>
          <input type="text" bind:value={discPath} placeholder="…or paste its path" style="flex:1" onkeydown={e => e.key === 'Enter' && extractDisc(discPath)}>
          <button disabled={discJob?.state === 'running' || !discPath} onclick={() => extractDisc(discPath)}>Extract</button>
        </div>
        {#if discJob?.state === 'running'}<div class="row dim">{discJob.note || 'working…'} <StopJob job={discJob} /></div>
        {:else if discJob?.state === 'stopped'}<div class="dim">Stopped. Extract again to finish it.</div>
        {:else if discJob?.state === 'error'}<div class="warn">{discJob.error}</div>
        {:else if discJob}<div class="ok">Extracted.</div>{/if}
        {#if discMsg}<div class="warn">{discMsg}</div>{/if}
      </div>
    {/if}
  </div>

  <details class="open-another">
    <summary><h2>Open another game</h2></summary>
    {@render opener()}
  </details>
  <StartMod bind:open={starting} {started} />
{/if}

  <div class="card" style="margin-top:16px">
    <h2 style="margin:0 0 6px">Dolphin or Rio</h2>
    <p class="dim" style="margin:0 0 8px">Play (top right) starts the game in this emulator: {g?.project ? "the decomp folder's built ISO" : g?.layout === 'iso' ? (g.writable ? 'the disc image, or its extracted folder once you changed something there' : 'the disc image') : 'the extracted folder, through sys/main.dol'}.</p>
    {#if emu?.exists}
      <div class="ok">{emu.configured ? 'Using' : 'Found'} {emu.path}</div>
    {:else}
      <div class="warn">No Dolphin or Rio found yet. Give the path of Dolphin.exe or Project Rio.exe, or the folder holding it.</div>
    {/if}
    <div class="row" style="margin-top:8px">
      <button onclick={pickEmu}>Choose Dolphin or Rio…</button>
      <input type="text" style="flex:1" bind:value={emuPath} placeholder="…or paste the path of Dolphin.exe / Project Rio.exe" />
      <button class="primary" onclick={() => setEmu(emuPath)}>Use</button>
      {#if emu?.configured}<button onclick={() => setEmu('')} title="forget it and look in the usual places">Reset</button>{/if}
    </div>
    {#if emuMsg}<div class="warn" style="margin-top:6px">{emuMsg}</div>{/if}
  </div>

  <div class="card" style="margin-top:16px">
    <h2 style="margin:0 0 6px">Updates</h2>
    <div class="row">
      <span>Version <b>{app.update?.version ?? '…'}</b></span>
      {#if status?.latest}<span class="dim">· newest release {status.latest}</span>{/if}
      <button onclick={checkNow} disabled={updBusy}>Check now</button>
      <label class="dim"><input type="checkbox" checked={app.update?.check_updates ?? true} onchange={e => setAuto((e.target as HTMLInputElement).checked)}> check on start-up</label>
      <a href={app.update?.releases ?? '#'} target="_blank" class="dim">all releases</a>
    </div>
    {#if status?.error}
      <p class="dim" style="margin:8px 0 0">Could not check: {status.error}</p>
    {:else if status && !status.latest}
      <p class="dim" style="margin:8px 0 0">No release has been published yet.</p>
    {:else if status?.available}
      <p class="ok" style="margin:8px 0 0">MSSB Editor {status.latest} is available.</p>
      {#if status.notes}<pre style="margin:8px 0;max-height:220px;white-space:pre-wrap">{status.notes}</pre>{/if}
      <div class="row">
        {#if status.asset && status.can_install}
          <button class="primary" onclick={install} disabled={updBusy}>Install {status.latest}</button>
          <span class="dim">downloads {status.asset.name} ({kb(status.asset.size)}){opensInstaller ? ' and opens it; the editor closes itself so it can be replaced' : ''}</span>
        {:else if status.asset}
          <a class="btn" href={status.asset.url}>Download {status.asset.name}</a>
          <span class="dim">a development checkout is not replaced by an installer</span>
        {:else}
          <a class="btn" href={status.url} target="_blank">Open the release page</a>
          <span class="dim">no installer for this platform is attached to the release</span>
        {/if}
      </div>
      {#if updJob && updJob.state === 'running'}<div class="row" style="margin-top:8px"><span class="bar"><i style="width:{Math.round(updJob.progress * 100)}%"></i></span> <StopJob job={updJob} /></div>{/if}
    {/if}
    {#if updMsg}<p class="dim" style="margin:8px 0 0">{updMsg}</p>{/if}
  </div>
</div>

<style>
  .current { margin: 14px 0; }
  .disc { margin-top: 12px; padding-top: 10px; border-top: 1px solid var(--line); }
  .explorer { padding: 8px; }
  .explorer ul { list-style: none; margin: 6px 0 0; padding: 0; max-height: 300px; overflow: auto; }
  .explorer li { padding: 4px 8px; cursor: pointer; display: flex; justify-content: space-between; border-radius: 4px; }
  .explorer li:hover { background: var(--panel2); }
  .explorer li.iso { color: var(--acc2); }
  .cards { display: grid; grid-template-columns: repeat(auto-fit, minmax(220px, 1fr)); gap: 12px; margin: 14px 0; }
  .choice { display: flex; flex-direction: column; }
  .choice h2 { margin: 0 0 6px; font-size: 15px; }
  .choice p { margin: 0 0 12px; flex: 1; }
  .choice button { align-self: flex-start; }
  .explorer-wrap { margin-top: 12px; }
  .explorer-wrap > summary, .open-another > summary { cursor: pointer; color: var(--dim); margin: 4px 0 8px; }
  .open-another { margin: 12px 0 0; }
  .open-another > summary h2 { display: inline; margin: 0; font-size: 15px; }
</style>
