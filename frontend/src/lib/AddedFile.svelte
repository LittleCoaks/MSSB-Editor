<script lang="ts">
  // The part of a file's page that only an added file has: its name in C, where the code uses
  // it, and Rename and Remove.
  import { api, kb, type AddedFile } from './api'
  import { app } from './state.svelte'
  import { go, to } from './router.svelte'
  import AddedDialog from './AddedDialog.svelte'

  let { id }: { id: number } = $props()

  let a = $state<AddedFile | null>(null)
  let error = $state('')
  let renaming = $state(false)
  let removing = $state(false)
  let copied = $state(false)
  $effect(() => {
    const cur = id
    void app.version
    api.added(cur).then(x => { if (cur === id) { a = x; error = '' } }).catch(e => { if (cur === id) error = e.message })
  })

  // myLogoFile for tex/my_logo
  const variable = $derived((a?.name.split('/').pop() ?? '').split(/[^A-Za-z0-9]+/).filter(Boolean)
    .map((w, i) => i ? w[0].toUpperCase() + w.slice(1) : w.toLowerCase()).join('').replace(/^(?=\d)/, 'file'))
  const kind = $derived(app.entries.get(id)?.kind)
  const guide = $derived(kind === 'songs' ? 'songs-from-midi' : kind === 'anim' ? 'animations' : '')
  const code = $derived(!a ? ''
    : a.sounds ? `#include "musyx/musyx.h"\n#include "${a.header}"\n\n` + a.sounds.names.map(n => `sndFXStart(${n}, 0x7F, SOUND_PAN_CENTER);`).join('\n')
    : a.stream ? `#include "main/sound/jukebox.h"\n#include "${a.header}"\n\nStreamDescriptor ${variable}Stream = { ${a.c_name} };`
    : `#include "${a.header}"\n\nMatchFileDescriptor ${variable}File = { ${a.c_name} };`)

  async function copy() {
    await navigator.clipboard.writeText(code)
    copied = true
    setTimeout(() => copied = false, 1500)
  }
  async function rename(name: string) {
    const r = await api.renameAdded(id, name)
    await app.edited()
    renaming = false
    go('file', r.id!)
  }
  async function remove() {
    try {
      await api.removeAdded(id)
      await app.edited()
      go('files', 'added')
    } catch (e: any) { error = e.message; removing = false }
  }
</script>

{#if error}<p class="warn small">{error}</p>{/if}
{#if a}
  <section class="block">
    <h2>In your code</h2>
    <div class="code">
      <pre>{code}</pre>
      <button onclick={copy}>{copied ? 'Copied' : 'Copy'}</button>
    </div>
    {#if guide}<p class="dim small">Your code has to load the file before it can play it. <a href="https://github.com/ProjectRio/MSSB-Editor/blob/main/docs/added-assets.md#{guide}" target="_blank" rel="noreferrer">How to play it</a> has code to copy.</p>{/if}
    {#if a.sounds}
      <p class="dim small">These work once your code has loaded the group <code>{a.sounds.group}</code>. <a href="https://github.com/ProjectRio/MSSB-Editor/blob/main/docs/added-assets.md#sounds" target="_blank" rel="noreferrer">How to load it</a> has code to copy.</p>
      <p class="small" class:dim={a.sounds.memory <= a.sounds.free} class:warn={a.sounds.memory > a.sounds.free}>
        Takes {kb(a.sounds.memory)} of the game's audio memory while loaded. The game leaves {kb(a.sounds.free)} free in its fullest scene, {a.sounds.scene}{a.sounds.memory > a.sounds.free ? ', so sounds will be wrong if it is loaded there' : ''}.
      </p>
    {/if}
    {#if a.used_in.length}
      <p class="small">Used in {#each a.used_in.slice(0, 8) as u, i}{i ? ', ' : ''}<code>{u}</code>{/each}{a.used_in.length > 8 ? ` and ${a.used_in.length - 8} more places` : ''}.</p>
    {:else}
      <p class="dim small">No code uses it yet, so nothing {a.stream ? 'plays' : 'loads'} it. Build still packs it.</p>
    {/if}
    {#if a.made_by_build}
      <p class="small" class:dim={a.made_by_build.there}>The folder's build makes this file, at <code>{a.made_by_build.path}</code>. {a.made_by_build.there ? 'To change it, change what it is made from and build again.' : "It isn't made yet: Build makes it, and then this page shows what is in it."}</p>
    {/if}
    {#if a.copy}
      <p class="dim small">A copy of {#if a.copy_id !== null}<a href={to('file', a.copy_id)}>{a.copy}</a>{:else}{a.copy}{/if}, taken from your disc when you build. Your changes to that file are not in it. The pictures below can be changed for the copy alone.</p>
    {/if}
    <div class="row">
      <button onclick={() => renaming = true}>Rename…</button>
      {#if !removing}<button class="danger" onclick={() => removing = true}>Remove…</button>{/if}
    </div>
    {#if removing}
      <div class="confirm">
        <p>This deletes {#each a.files as f, i}{i ? ' and ' : ''}<code>{f}</code>{/each} from the folder. Undo brings it back.</p>
        {#if a.used_in.length}<p class="warn">The code that uses it won't compile until you change it.</p>{/if}
        <div class="row">
          <button class="danger" onclick={remove}>Delete {a.name}</button>
          <button onclick={() => removing = false}>Cancel</button>
        </div>
      </div>
    {/if}
  </section>
  {#if renaming}
    <AddedDialog title="Rename {a.name}" action="Rename" name={a.name} stream={a.stream} onsave={rename} onclose={() => renaming = false} />
  {/if}
{/if}

<style>
  h2 { font-size: 14px; margin: 0 0 8px; }
  .code { display: flex; align-items: flex-start; gap: 10px; }
  pre { margin: 0; padding: 10px 12px; background: var(--panel2); border: 1px solid var(--line); border-radius: 6px; overflow-x: auto; user-select: text; }
  p { margin: 8px 0; }
  .confirm { margin-top: 10px; padding: 10px 12px; border: 1px solid var(--line); border-radius: 6px; }
  .confirm p { margin: 0 0 8px; }
</style>
