<script lang="ts">
  // A picture of a file: the model drawn in 3D where it has one, else its texture.
  // It is only made once the tile scrolls into view.
  import { app } from './state.svelte'
  import { urls } from './api'
  import { shot, type Shot } from './thumb3d'

  let { model, tex = null }: { model?: Shot; tex?: number | null } = $props()
  let el: HTMLElement
  let near = $state(false)
  let src = $state('')
  let hidden = $state(false)

  $effect(() => {
    const io = new IntersectionObserver(xs => { if (xs.some(x => x.isIntersecting)) { near = true; io.disconnect() } }, { rootMargin: '200px' })
    io.observe(el.parentElement!)   // this element has no box of its own
    return () => io.disconnect()
  })
  $effect(() => {
    if (!near) return
    app.version
    let live = true
    const flat = tex === null ? '' : urls.thumb(tex) + '&v=' + app.version
    if (model) shot(model).then(u => { if (live) src = u }).catch(() => { if (live) src = flat })
    else src = flat
    return () => { live = false }
  })
</script>

<span class="thumb" bind:this={el}>{#if src}<img {src} alt="" class:hidden onload={() => (hidden = false)} onerror={() => (hidden = true)}>{/if}</span>

<style>
  .thumb { display: contents; }
  .hidden { visibility: hidden; }
</style>
