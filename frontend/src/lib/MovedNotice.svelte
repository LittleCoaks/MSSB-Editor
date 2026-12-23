<script lang="ts">
  // A warning when the edits move the game's code in memory: Project Rio's codes expect it in
  // its original place. With `file`, only on the page of a file that does it.
  import { api, type Moved } from './api'
  import { app } from './state.svelte'
  import { to } from './router.svelte'

  let { file }: { file?: number } = $props()
  let moved = $state<Moved | null>(null)

  $effect(() => {
    void app.version
    api.moved().then(m => (moved = m)).catch(() => (moved = null))
  })
  const shown = $derived(moved && (file === undefined || moved.files.some(f => f.id === file)) ? moved : null)
</script>

{#if shown}
  <div class="moved">
    <b>This can crash in Project Rio with its codes on.</b> It works in plain Dolphin.
    <div class="small">
      {#each shown.files as f, i}{i ? ', ' : ''}{#if f.id === file}This file{:else}<a href={to('file', f.id)}>{f.path}</a>{/if}
        now takes {Math.abs(f.bytes)} bytes {f.bytes > 0 ? 'more' : 'less'} memory{/each}.
      That moves the game's code, and Rio's codes expect it in its original place.
      {#if shown.letters}Making any text in {shown.files[0].id === file ? 'this file' : 'it'} {shown.letters} {shown.letters === 1 ? 'letter' : 'letters'} shorter puts it back.{/if}
    </div>
  </div>
{/if}

<style>
  .moved { margin: 12px 0; padding: 8px 12px; border: 1px solid var(--warn); border-radius: var(--radius); font-size: 13px; }
  .moved .small { margin-top: 4px; }
</style>
