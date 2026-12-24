<script lang="ts">
  // Asks for the name of an added file: a new one, a copy of one of the game's, or a new name.
  import { cNameOf } from './api'

  let { title, action, name = '', pick = false, stream = false, onsave, onclose }: {
    title: string; action: string; name?: string
    pick?: boolean                                      // also asks for the file
    stream?: boolean                                    // the file is streamed music
    onsave: (name: string, file: File | null, options: Record<string, string>) => Promise<void>; onclose: () => void
  } = $props()

  // svelte-ignore state_referenced_locally
  let value = $state(name)
  let file = $state<File | null>(null)
  let error = $state('')
  let busy = $state(false)
  let box: HTMLInputElement | undefined = $state()
  $effect(() => { box?.focus(); box?.select() })

  const FORMATS = [
    ['RGB5A3', 'good for most pictures'],
    ['CMPR', 'a quarter of the size, less exact'],
    ['RGBA8', 'exact, twice the size'],
    ['RGB565', 'finer colours, nothing see-through'],
    ['C8', '256 colours, half the size'],
    ['C4', '16 colours, a quarter of the size'],
    ['IA8', 'greys, fully see-through'],
    ['IA4', 'few greys, half the size'],
    ['I8', 'brightness only, half the size'],
    ['I4', 'brightness only, a quarter of the size'],
  ]
  let format = $state('RGB5A3')
  const picture = $derived(!!file && /\.png$/i.test(file.name))

  // made from a page of the game, which gives the instruments or the skeleton
  const elsewhere = $derived(!pick || !file ? ''
    : /\.midi?$/i.test(file.name) ? 'A MIDI file needs instruments. Open Music, then Import MIDI… on the song whose instruments it should use, and press Add as a new song….'
    : /\.(glb|gltf)$/i.test(file.name) ? 'An animation needs a skeleton. Open the file of the character or object that it moves, play one of its animations, and press Add a new animation….' : '')
  const audio = $derived(!!file && /\.(wav|mp3|flac|ogg|m4a|aac|opus|wma)$/i.test(file.name))
  let as = $state<'sound' | 'stream'>('sound')
  const song = $derived(!pick ? stream : audio ? as === 'stream' : !!file && /\.adp$/i.test(file.name))

  const clean = $derived(value.trim())
  function choose(f: File | null) {
    file = f
    // a guess that can be changed: long recordings are songs
    if (f) as = f.size > (/\.wav$/i.test(f.name) ? 4e6 : 6e5) ? 'stream' : 'sound'
    // a name the user typed stays
    if (f && !clean) value = f.name.replace(/\.[^.]*$/, '').replace(/[^A-Za-z0-9_-]+/g, '_')
  }
  async function save(e: Event) {
    e.preventDefault()
    busy = true; error = ''
    try { await onsave(clean, file, picture ? { format } : song ? { as: 'stream' } : audio ? { as } : {}) } catch (x: any) { error = x.message } finally { busy = false }
  }
</script>

<svelte:window onkeydown={e => { if (e.key === 'Escape' && !busy) { e.preventDefault(); onclose() } }} />

<div class="scrim">
  <div class="dialog" role="dialog" aria-modal="true" aria-labelledby="added-title">
  <form onsubmit={save}>
    <h2 id="added-title">{title}</h2>
    {#if pick}
      <div class="row">
        <label class="btn">Choose a file… <input type="file" hidden onchange={e => choose((e.target as HTMLInputElement).files?.[0] ?? null)}></label>
        <span class="small" class:dim={!file}>{file ? file.name : "A PNG picture, a sound or song (WAV, MP3, FLAC or OGG), or a file in the game's own format."}</span>
      </div>
      {#if elsewhere}<p class="warn small">{elsewhere}</p>{/if}
      {#if picture}
        <label class="name">Stored as
          <select bind:value={format}>{#each FORMATS as [f, about]}<option value={f}>{f}: {about}</option>{/each}</select>
        </label>
      {:else if audio}
        <label class="name">Add it as
          <select bind:value={as}>
            <option value="sound">a sound effect: starts at once, kept in memory</option>
            <option value="stream">streamed music: plays from the disc, any length</option>
          </select>
        </label>
        {#if song}<p class="dim small">It is converted now, which takes a few seconds.</p>
        {:else}<p class="dim small">It is stored in mono. You can add more sounds to the same file afterwards.</p>{/if}
      {/if}
    {/if}
    <label class="name">Name <input type="text" bind:this={box} bind:value placeholder="tex/my_logo" spellcheck="false" autocomplete="off"></label>
    <p class="dim small">
      {#if clean}In C it is <code>{cNameOf(clean, song)}</code>.{:else}Letters, digits, _ and -, with / between folders.{/if}
    </p>
    {#if error}<p class="warn small">{error}</p>{/if}
    <div class="buttons">
      <button class="primary" type="submit" disabled={busy || !clean || (pick && !file) || !!elsewhere}>{busy && pick && song ? 'Converting…' : action}</button>
      <button type="button" onclick={onclose} disabled={busy}>Cancel</button>
    </div>
  </form>
  </div>
</div>

<style>
  .scrim { position: fixed; inset: 0; background: rgba(0, 0, 0, 0.45); display: flex; align-items: center; justify-content: center; z-index: 100; }
  .dialog { background: var(--panel); border: 1px solid var(--line); border-radius: 8px; padding: 18px 20px; width: min(480px, calc(100vw - 40px)); }
  h2 { margin: 0 0 14px; font-size: 16px; }
  .name { display: flex; align-items: center; gap: 10px; margin-top: 12px; }
  .name input, .name select { flex: 1; min-width: 0; }
  p { margin: 8px 0 0; overflow-wrap: anywhere; }
  .buttons { display: flex; gap: 8px; justify-content: flex-end; margin-top: 16px; }
</style>
