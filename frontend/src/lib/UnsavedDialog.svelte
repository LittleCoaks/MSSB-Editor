<script lang="ts">
  import { ask, answerAsk } from './unsaved.svelte'

  let busy = $state(false)
  let saveBtn: HTMLButtonElement | undefined = $state()

  const words = $derived(ask.count === 1 ? '1 edit is not saved.' : `${ask.count} edits are not saved.`)

  // focus goes to Save when the question opens
  $effect(() => { if (ask.open) requestAnimationFrame(() => saveBtn?.focus()) })

  async function act(choice: 'save' | 'other' | 'stay') {
    busy = true
    await answerAsk(choice)
    busy = false
  }
  function key(e: KeyboardEvent) {
    if (ask.open && e.key === 'Escape') { e.preventDefault(); act('stay') }
  }
</script>

<svelte:window onkeydown={key} />

{#if ask.open}
  <div class="scrim">
    <div class="dialog" role="alertdialog" aria-modal="true" aria-labelledby="unsaved-title" aria-describedby="unsaved-text">
      <h2 id="unsaved-title">{ask.q.title}</h2>
      <p id="unsaved-text">{words}</p>
      {#if ask.error}<p class="warn small">{ask.error}</p>{/if}
      <div class="buttons">
        <button class="primary" bind:this={saveBtn} onclick={() => act('save')} disabled={busy}>{ask.q.save}</button>
        <button class:danger={ask.q.discard} onclick={() => act('other')} disabled={busy}>{ask.q.other}</button>
        <button onclick={() => act('stay')} disabled={busy}>Stay here</button>
      </div>
    </div>
  </div>
{/if}

<style>
  .scrim { position: fixed; inset: 0; background: rgba(0, 0, 0, 0.45); display: flex; align-items: center; justify-content: center; z-index: 100; }
  .dialog { background: var(--panel); border: 1px solid var(--line); border-radius: 8px; padding: 18px 20px; width: min(440px, calc(100vw - 40px)); }
  h2 { margin: 0 0 8px; font-size: 16px; }
  p { margin: 0 0 16px; }
  .buttons { display: flex; gap: 8px; justify-content: flex-end; flex-wrap: wrap; }
</style>
