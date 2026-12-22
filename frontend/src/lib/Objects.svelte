<script lang="ts">
  // Every model that is not a character's or a stadium's, as a gallery. Unused data is hidden unless asked for.
  import { app } from './state.svelte'
  import { to } from './router.svelte'
  import { isDebug, isObject, isUnused } from './places'
  import Thumb from './Thumb.svelte'

  let filter = $state('')
  let showUnused = $state(false)
  const q = $derived(filter.trim().toLowerCase())
  const list = $derived.by(() => {
    const out = [...app.entries.values()]
      .filter(e => isObject(e) && (showUnused || !(isUnused(e) || isDebug(e))))
      .filter(e => !q || [app.nameOf(e), e.path, e.known, e.label, String(e.id)].some(s => s.toLowerCase().includes(q)))
    return out.sort((a, b) => app.nameOf(a).localeCompare(app.nameOf(b)))
  })
</script>

<div class="page">
  <div class="pagehead">
    <div>
      <h1>Objects</h1>
      <div class="dim small">Balls, items and other models. Characters and stadiums have their own pages.</div>
    </div>
    <div class="row">
      <input type="search" placeholder="Filter objects…" bind:value={filter}>
      <label><input type="checkbox" bind:checked={showUnused}> Show unused and debug</label>
    </div>
  </div>
  <p class="dim small">{list.length} {list.length === 1 ? 'object' : 'objects'}</p>

  {#if list.length}
    <div class="tiles">
      {#each list as e (e.id)}
        <a class="tile" href={to('file', e.id)}>
          <span class="pic checker">
            <Thumb model={{ entry: e.id }} tex={e.ntex ? e.id : null} />
          </span>
          <span class="nm" title={app.nameOf(e)}>{app.nameOf(e)}</span>
          <span class="dim small">{isUnused(e) ? 'unused · ' : isDebug(e) ? 'debug · ' : ''}#{e.id}</span>
        </a>
      {/each}
    </div>
  {:else}
    <p class="dim">Nothing matches.</p>
  {/if}
</div>
