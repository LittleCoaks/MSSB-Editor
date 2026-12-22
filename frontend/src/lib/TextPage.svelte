<script lang="ts">
  // Every string the game shows: search all of them, or open a text file.
  import { app } from './state.svelte'
  import { to } from './router.svelte'
  import { api } from './api'

  let q = $state('')
  let hits = $state<{ entry: number; n: number; text: string }[]>([])
  let searching = $state(false)
  let err = $state('')
  let token = 0

  // waits for a pause in typing, and drops answers to searches that were overtaken
  $effect(() => {
    const term = q.trim()
    const t = ++token
    if (term.length < 2) { hits = []; searching = false; err = ''; return }
    searching = true
    const timer = setTimeout(async () => {
      try {
        const r = await api.textSearch(term)
        if (t === token) { hits = r.matches; err = '' }
      } catch (e: any) {
        if (t === token) err = e.message
      } finally {
        if (t === token) searching = false
      }
    }, 300)
    return () => clearTimeout(timer)
  })

  const nameOf = (id: number) => { const e = app.entries.get(id); return e ? app.nameOf(e) : '#' + id }
  const textFiles = $derived([...app.entries.values()].filter(e => e.kind === 'text').sort((a, b) => app.nameOf(a).localeCompare(app.nameOf(b))))
</script>

<div class="page">
  <h1>Text</h1>
  <p class="dim small">Everything the game writes on screen. Search all of it, or open a text file{app.canEdit ? ' to change it' : ''}.</p>
  <input type="search" placeholder="Search every string, e.g. “strike”" bind:value={q} class="search">

  {#if err}
    <div class="warn">{err}</div>
  {:else if q.trim().length >= 2}
    <section class="block">
      <h2>{searching ? 'Searching…' : `${hits.length} ${hits.length === 1 ? 'match' : 'matches'}`}</h2>
      <ul class="hits">
        {#each hits as h (h.entry + ':' + h.n)}
          <li>
            <a href={to('file', h.entry, 'text:' + h.n)}>{nameOf(h.entry)}</a>
            <span class="dim small">string {h.n}</span>
            <div class="snip">{h.text}</div>
          </li>
        {/each}
      </ul>
    </section>
  {/if}

  <section class="block">
    <h2>Text files</h2>
    <ul class="files">
      {#each textFiles as e (e.id)}
        <li><a href={to('file', e.id)}>{app.nameOf(e)}</a> <span class="dim small mono">{e.path}</span></li>
      {/each}
    </ul>
    {#if !textFiles.length}<p class="dim">No text files found.</p>{/if}
  </section>
</div>

<style>
  .search { width: 100%; max-width: 520px; margin: 8px 0 4px; }
  ul { list-style: none; margin: 0; padding: 0; }
  .hits li, .files li { padding: 7px 0; border-bottom: 1px solid var(--line); }
  .snip { color: var(--fg); margin-top: 2px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .mono { font-family: ui-monospace, Consolas, monospace; }
</style>
