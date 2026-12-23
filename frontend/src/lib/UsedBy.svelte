<script lang="ts">
  import { sourceUrl, type CodeUse, type FileUse } from './api'

  let { uses, commit }: { uses: FileUse[]; commit: string | null } = $props()

  const LIMIT = 6
  type Row = { table: string; file: string | null; line: number | null; by: CodeUse[]; more: number }

  // One row per table: the functions that load it, each once, with the file each is in.
  function group(list: FileUse[]): Row[] {
    const m = new Map<string, Row>()
    for (const u of list) {
      let r = m.get(u.table)
      if (!r) { r = { table: u.table, file: u.file, line: u.line, by: [], more: 0 }; m.set(u.table, r) }
      for (const b of u.by) if (!r.by.some(x => x.file === b.file && x.fn === b.fn && (b.fn || x.line === b.line))) r.by.push(b)
      r.more += Math.max(0, u.by_total - u.by.length)
    }
    return [...m.values()]
  }
  const main = $derived(group(uses.filter(u => !u.debug)))
  const debug = $derived(group(uses.filter(u => u.debug)))
  let all = $state(false)
  const shown = $derived(all ? main : main.slice(0, LIMIT))
  const base = (file: string) => file.split('/').pop() ?? file
</script>

{#snippet rows(list: Row[])}
  <table>
    <thead><tr><th>Table</th><th>Loaded by</th></tr></thead>
    <tbody>
      {#each list as r}
        <tr>
          <td>{#if r.file}<a href={sourceUrl(commit, r.file, r.line)} target="_blank" rel="noopener">{r.table}</a>{:else}{r.table}{/if}</td>
          <td>
            {#each r.by as b, i}{#if i}, {/if}<a href={sourceUrl(commit, b.file, b.line)} target="_blank" rel="noopener">{b.fn ? `${b.fn} in ` : ''}{base(b.file)}</a>{/each}
            {#if !r.by.length}<span class="dim">no function named</span>{/if}
            {#if r.more}<span class="dim"> and {r.more} more</span>{/if}
          </td>
        </tr>
      {/each}
    </tbody>
  </table>
{/snippet}

{#if main.length || debug.length}
  <section class="block">
    <h3>Used by</h3>
    {#if main.length}
      {@render rows(shown)}
      {#if main.length > LIMIT}
        <button class="small" onclick={() => (all = !all)}>{all ? 'Show fewer' : `Show all ${main.length}`}</button>
      {/if}
    {/if}
    {#if debug.length}
      <details class="small" style="margin-top:10px">
        <summary class="dim">Also in the debug menu ({debug.length})</summary>
        <div style="margin-top:6px">{@render rows(debug)}</div>
      </details>
    {/if}
  </section>
{/if}
