<script lang="ts">
  import { api, urls } from './api'
  import { app } from './state.svelte'
  import { to } from './router.svelte'
  import AddedDialog from './AddedDialog.svelte'

  // Replaces the animation that the viewer plays with one from a glTF file.
  let { id, section, bank, clip, onchanged }: { id: number; section: number; bank: string; clip: string; onchanged: () => Promise<void> } = $props()

  type About = Awaited<ReturnType<typeof api.animation>>
  let about = $state<About | null>(null)
  let busy = $state(false)
  let otherLength = $state(false)
  let note = $state<{ text: string; bad: boolean } | null>(null)
  let more = $state<string[]>([])

  $effect(() => {
    const b = bank
    about = null
    api.animation(b).then(r => { if (b === bank) about = r })
      .catch(e => { if (b === bank) note = { text: e.message, bad: true } })
  })
  // what was said about one animation says nothing about the next
  $effect(() => { void [id, section, bank, clip]; note = null; more = []; otherLength = false })

  // adding one as a file of its own
  let own = $state.raw<File | null>(null)
  let choices = $state<{ name: string; frames: number }[]>([])
  let chosen = $state('')
  let adding = $state(false)
  $effect(() => { void [id, section, bank]; own = null })
  async function open(f: File | null) {
    if (!f) return
    busy = true; more = []; note = { text: 'reading…', bad: false }
    try {
      const fd = new FormData()
      fd.append('file', f)
      choices = (await api.animationsIn(fd)).animations
      // the one with a name of its own is more likely than one of the game's
      chosen = choices[choices.length - 1].name
      own = f; note = null
    } catch (e: any) { note = { text: sentence(e.message), bad: true } } finally { busy = false }
  }
  async function add(as: string) {
    const fd = new FormData()
    fd.append('file', own!); fd.append('bank', bank); fd.append('animation', chosen); fd.append('name', as)
    await api.addAnimation(id, section, fd)
    adding = false; own = null
    await app.edited()
    await onchanged()
    note = { text: `Added ${as}. It is in the list of animations above, as "added: ${as}".`, bad: false }
  }

  const name = $derived(clip.split(' / ').pop() ?? clip)
  const sentence = (s: string) => s[0].toUpperCase() + s.slice(1).replace(/\.?$/, '.')
  const list = (a: string[]) => a.length < 2 ? a.join('') : `${a.slice(0, -1).join(', ')} and ${a[a.length - 1]}`

  async function replace(f: File | null) {
    if (!f || !about) return
    busy = true; more = []; note = { text: 'reading…', bad: false }
    try {
      const fd = new FormData()
      fd.append('file', f); fd.append('bank', bank); fd.append('name', clip)
      if (otherLength) fd.append('other_length', '1')
      const r = await api.replaceAnimation(id, section, fd)
      const n = r.animation.bones
      const text = n ? `Replaced. ${n === 1 ? '1 bone moves' : `${n} bones move`} differently.` : 'Replaced. Only the length is different.'
      const others = await app.withOthers(r.animation.entry, about.copies, onchanged)
      note = { text: text + others, bad: false }
      more = r.animation.notes
    } catch (e: any) { note = { text: sentence(e.message), bad: true } } finally { busy = false }
  }
</script>

{#if about?.why}
  <p class="dim small">{sentence(about.why)}</p>
{:else if about}
  <p class="small">
    Before you start: set Blender's frame rate to 30 fps, then import the download.
    {#if about.largest !== null}This animation file is {about.size.toLocaleString('en')} bytes and can be up to about {(Math.floor(about.largest / 1000) * 1000).toLocaleString('en')} with the game as it is now. More keys make it larger.{/if}
  </p>
  <div class="row">
    <label class="btn" class:off={busy}>Replace {name}… <input type="file" accept=".glb" hidden disabled={busy} onchange={e => { const el = e.target as HTMLInputElement; replace(el.files?.[0] ?? null); el.value = '' }}></label>
    <a class="btn" href={urls.glb(id, section, bank)}>Download the model with these animations (.glb)</a>
    {#if note}<span class="small {note.bad ? 'warn' : 'ok'}">{note.text}</span>{/if}
  </div>
  {#if app.canAdd}
    <div class="row">
      {#if own}
        <label class="small">Animation <select bind:value={chosen}>{#each choices as c}<option value={c.name}>{c.name || '(no name)'} · {Math.round(c.frames * 10) / 10} frames</option>{/each}</select></label>
        <button disabled={busy} onclick={() => (adding = true)}>Name it and add…</button>
        <button onclick={() => (own = null)}>Cancel</button>
      {:else}
        <label class="btn" class:off={busy} title="Keeps the game's own animations, and puts yours beside them for your C code to play">Add a new animation… <input type="file" accept=".glb" hidden disabled={busy} onchange={e => { const el = e.target as HTMLInputElement; open(el.files?.[0] ?? null); el.value = '' }}></label>
      {/if}
    </div>
  {/if}
  {#if adding}<AddedDialog title="Add the animation to the game" action="Add" name={`anim/${(chosen.split(' / ').pop() ?? '').replace(/[^A-Za-z0-9_-]+/g, '_')}`} onsave={add} onclose={() => (adding = false)} />{/if}
  {#if more.length}<ul class="small">{#each more as m}<li>{m}</li>{/each}</ul>{/if}
  <p class="small">
    <label><input type="checkbox" bind:checked={otherLength} disabled={busy}> Allow another length</label>
    <span class="dim">{about.waits ? `The game waits for ${about.waits} here, so another length changes the timing of play.` : 'As far as is known, the game doesn\'t wait for these animations to end.'}</span>
  </p>
  <p class="dim small">
    The animation is in <a href={to('file', about.entry)}>{app.nameOf(app.entries.get(about.entry)!)}</a>{about.used.length ? `, which the game uses for ${list(about.used)}` : ''}.
    {#if about.characters.length > 1}{' '}A change shows on all who share it: {list(about.characters)}.{/if}
    {#if about.other_rate}{' '}The game uses it at {about.other_rate.hz} Hz. At {110 - about.other_rate.hz} Hz it uses <a href={to('file', about.other_rate.other)}>another file</a>, so make the change in both.{/if}
  </p>
  <details class="small">
    <summary class="dim">How to make a replacement</summary>
    <p>The frame rate is in Blender's Output properties. Blender's own 24 moves the poses off the game's frames, and such a file is refused.</p>
    <p>Pick the animation in the Action Editor, change it in Pose Mode, and export everything as glTF Binary (.glb). Keep the animation's name, or export only that one. Only {name} is taken from the file, so replace each animation that you changed.</p>
    <p>Bones that you didn't move keep the game's own keys. Leave the bones as they are in Edit Mode, and don't rename or add any.</p>
    {#if about.used.length}
      <p>The moment of contact or release isn't in this file and stays where it was. A swing should meet the ball at the same frame as the original, and a throw should let go at the same frame.</p>
      <p>The hands' grips and the faces are changed with the model, on its shape keys. When they switch isn't changed here.</p>
    {/if}
  </details>
{:else if note}
  <p class="small warn">{note.text}</p>
{/if}

<style>
  .off { opacity: .5; pointer-events: none; }
  ul { margin: 6px 0 0; padding-left: 18px; }
  details { margin-top: 8px; max-width: 72ch; }
  summary { cursor: pointer; }
  p { margin: 6px 0 0; }
</style>
