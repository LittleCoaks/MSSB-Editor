<script lang="ts">
  // The search box in the top bar: Ctrl+K, type a name, press Enter.
  import Thumb from './Thumb.svelte'
  import { find } from './places'

  let q = $state('')
  let open = $state(false)
  let at = $state(0)
  let box = $state<HTMLInputElement>()
  let list = $state<HTMLElement>()
  const hits = $derived(open ? find(q) : [])
  $effect(() => { q; at = 0 })

  function choose(href: string) { open = false; q = ''; box?.blur(); location.hash = href }
  function key(e: KeyboardEvent) {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault()
      at = Math.max(0, Math.min(hits.length - 1, at + (e.key === 'ArrowDown' ? 1 : -1)))
      list?.children[at]?.scrollIntoView({ block: 'nearest' })
    } else if (e.key === 'Enter' && hits[at]) choose(hits[at].href)
    else if (e.key === 'Escape') { open = false; box?.blur() }
  }
  function shortcut(e: KeyboardEvent) {
    const typing = /^(INPUT|TEXTAREA|SELECT)$/.test((e.target as HTMLElement).tagName)
    if (((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') || (e.key === '/' && !typing)) { e.preventDefault(); box?.focus(); box?.select() }
  }
</script>

<svelte:window onkeydown={shortcut} onhashchange={() => { open = false; q = '' }} />
<div class="search">
  <input type="search" placeholder="Search for anything in the game (Ctrl+K)" aria-label="Search" bind:value={q} bind:this={box}
    onfocus={() => (open = true)} onblur={() => (open = false)} onkeydown={key} oninput={() => (open = true)}>
  {#if open && q.trim()}
    <div class="hits" bind:this={list} role="listbox">
      {#each hits as h, i (h.href)}
        <!-- mousedown comes before the box loses focus and closes the list -->
        <a role="option" aria-selected={i === at} tabindex="-1" class:on={i === at} href={h.href} onmousedown={e => { e.preventDefault(); choose(h.href) }}>
          <span class="pic">{#if h.model || h.thumb !== null}<Thumb model={h.model} tex={h.thumb} />{/if}</span>
          <span class="nm">{h.label}</span><span class="dim small">{h.what}</span>
        </a>
      {:else}<p class="dim">Nothing matches “{q}”.</p>{/each}
    </div>
  {/if}
</div>

<style>
  .search { position: relative; flex: 1; max-width: 560px; }
  input { width: 100%; }
  .hits { position: absolute; z-index: 50; top: calc(100% + 4px); left: 0; right: 0; max-height: 60vh; overflow: auto; background: var(--panel2); border: 1px solid var(--line); border-radius: var(--radius); padding: 4px; }
  a { display: flex; align-items: center; gap: 10px; padding: 5px 8px; border-radius: 6px; color: var(--fg); }
  a:hover, a.on { background: var(--sel); text-decoration: none; }
  .pic { width: 28px; height: 28px; flex: none; display: flex; align-items: center; justify-content: center; }
  .pic :global(img) { max-width: 100%; max-height: 100%; }
  .nm { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  p { padding: 4px 10px; margin: 0; }
</style>
