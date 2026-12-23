<script lang="ts">
  import { api, urls } from './api'
  import { app } from './state.svelte'

  // Replaces the model that the viewer shows with a glTF file.
  let { id, section, copies = [], onchanged }: { id: number; section: number; copies?: number[]; onchanged: () => Promise<void> } = $props()

  let info = $state<{ why: string | null; stadium: boolean; skeleton: boolean; shapes: boolean } | null>(null)
  let busy = $state(false)
  let note = $state<{ text: string; bad: boolean } | null>(null)
  let more = $state<string[]>([])

  $effect(() => {
    const i = id, s = section
    info = null; note = null; more = []
    api.modelReplace(i, s).then(r => { if (i === id && s === section) info = r })
      .catch(e => { if (i === id && s === section) note = { text: e.message, bad: true } })
  })

  async function replace(f: File | null) {
    if (!f) return
    busy = true; more = []; note = { text: 'reading…', bad: false }
    try {
      const fd = new FormData(); fd.append('file', f)
      const r = await api.replaceModel(id, section, fd)
      const n = r.model.textures
      const text = `Replaced with ${r.model.triangles.toLocaleString()} triangles${n ? ` and ${n} new texture${n === 1 ? '' : 's'}` : ''}.`
      const others = await app.withOthers(id, copies, onchanged)
      note = { text: text + others, bad: false }
      more = r.model.notes
    } catch (e: any) { note = { text: e.message, bad: true } } finally { busy = false }
  }
</script>

{#if info?.why}
  <p class="dim small">{info.why[0].toUpperCase() + info.why.slice(1)}.</p>
{:else if info}
  <div class="row">
    <label class="btn" class:off={busy}>Replace this model… <input type="file" accept=".glb" hidden disabled={busy} onchange={e => { const el = e.target as HTMLInputElement; replace(el.files?.[0] ?? null); el.value = '' }}></label>
    <a class="btn" href={urls.glb(id, section)}>Download this model (.glb)</a>
    {#if note}<span class="small {note.bad ? 'warn' : 'ok'}">{note.text}</span>{/if}
  </div>
  {#if more.length}<ul class="small">{#each more as m}<li>{m}</li>{/each}</ul>{/if}
  <details class="small">
    <summary class="dim">How to make a replacement</summary>
    <p>Download the model, change it in Blender, and export it as glTF Binary (.glb). In the export settings, under Data &gt; Mesh, set Vertex Color to Active, or the model loses its shading.</p>
    <p>Keep the names of the materials that the model already has, since a name says how the game draws the surface. A material with a new name brings its own picture or colour. Pictures of existing materials are changed on the Textures tab.</p>
    {#if info.skeleton}
      <p>The game's animations move the bones by number, so keep the skeleton with its bones and their names. Bones can't be added. Give new meshes an Armature modifier and vertex groups named after the bones, or make a bone their parent. A point can have up to four bones.</p>
      <p>This file is one of several that show the character. A match uses model.dat up close and model_lod.dat farther away. Even the pitcher that the batter sees is the second one. The hands, the selection screens and the challenge map have files of their own. Replace each one that should change.</p>
      <p>The characters of a match share one block of memory, and the largest one decides how much of it each gets. A model that is too large is refused. Shade new parts smooth where you can: flat shading gives each triangle its own points, which makes the model several times larger.</p>
    {/if}
    {#if info.shapes}
      <p>The shape keys are the expressions or the grips of this model. Keep their names (shape 1, shape 2, …), since the animations pick them by number. A mesh without them keeps one shape. The bat and the ball are part of the hand that holds them, and are shrunk to a point in the shapes without them. A hand is in more than one file, and those change together.</p>
    {/if}
    {#if info.stadium}
      <p>A stadium can also be made from nothing. Keep the original open in Blender as a guide to size and place. Players' shadows fall on surfaces that lie flat.</p>
      <p>This changes only what is drawn. What the ball and the players meet is under Walls and ground, below. The original's props stay, such as signs and trees. Hiding those needs a change to the game's code.</p>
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
