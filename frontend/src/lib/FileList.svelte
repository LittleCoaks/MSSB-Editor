<script lang="ts">
  // A table of files. Each name opens the file's page. The technical columns show in the technical view.
  import { app } from './state.svelte'
  import { to } from './router.svelte'
  import { hex, kb, type EntrySummary } from './api'
  import { kindOf } from './places'

  let { entries, technical = false, empty = 'No files match.' }: { entries: EntrySummary[]; technical?: boolean; empty?: string } = $props()
  const STEP = 200
  let shown = $state(STEP)
  // a new list starts again at the top
  $effect(() => { entries; shown = STEP })
  const changed = $derived(new Set(app.modified))
  const visible = $derived(entries.slice(0, shown))
</script>

{#if !entries.length}
  <p class="dim">{empty}</p>
{:else}
  <div class="tablewrap">
    <table>
      <thead><tr>
        {#if technical}<th class="num">id</th><th class="num">offset</th><th class="num">on disc</th>{/if}
        <th>name</th><th>kind</th><th class="num">size</th>
        {#if technical}<th>module</th><th>symbol</th>{/if}
      </tr></thead>
      <tbody>
        {#each visible as e (e.id)}
          <tr>
            {#if technical}
              <td class="num">{e.id}</td>
              <td class="num mono">{hex(e.offset)}</td>
              <td class="num">{e.compressed ? kb(e.disc_size) : '–'}</td>
            {/if}
            <td><a href={to('file', e.id)}>{app.nameOf(e)}</a>{#if changed.has(e.id)} <span class="ok" title="Changed">●</span>{/if}</td>
            <td><span class="badge">{kindOf(e)}</span></td>
            <td class="num">{kb(e.size)}</td>
            {#if technical}
              <td class="dim">{e.module}</td>
              <td class="mono dim">{e.symbol}</td>
            {/if}
          </tr>
        {/each}
      </tbody>
    </table>
    {#if shown < entries.length}
      <div class="more"><button onclick={() => (shown += STEP)}>Show more ({entries.length - shown} left)</button></div>
    {/if}
  </div>
{/if}

<style>
  .tablewrap { overflow: auto; flex: 1; min-height: 0; }
  table { width: 100%; font-size: 13px; }
  th { position: sticky; top: 0; background: var(--panel); white-space: nowrap; }
  td { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; max-width: 360px; }
  .num { text-align: right; }
  .mono { font-family: ui-monospace, Consolas, monospace; }
  .more { text-align: center; margin: 14px 0; }
</style>
