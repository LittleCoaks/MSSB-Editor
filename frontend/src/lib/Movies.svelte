<script lang="ts">
  // The videos in the game, one tile each. A tile opens the movie's file page.
  import { app } from './state.svelte'
  import { to } from './router.svelte'
  import { kb } from './api'

  const movies = $derived([...app.entries.values()].filter(e => e.kind === 'hvqm4').sort((a, b) => a.id - b.id))
</script>

<div class="page">
  <h1>Movies</h1>
  <p class="dim small">The videos in the game, such as the intro.</p>
  {#if movies.length}
    <div class="tiles">
      {#each movies as e (e.id)}
        <a class="tile" href={to('file', e.id)}>
          <span class="pic checker"><span class="play">▶</span></span>
          <span class="nm" title={app.nameOf(e)}>{app.nameOf(e)}</span>
          <span class="dim small">{kb(e.size)}</span>
        </a>
      {/each}
    </div>
  {:else}
    <p class="dim">No movies found.</p>
  {/if}
</div>

<style>
  .play { font-size: 34px; color: var(--dim); }
</style>
