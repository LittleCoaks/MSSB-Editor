<script lang="ts">
  import { api, urls } from './api'
  import { app } from './state.svelte'

  // Replaces what the ball and the players meet in a stadium with a glTF file.
  let { id, copies = [], onchanged }: { id: number; copies?: number[]; onchanged: () => Promise<void> } = $props()

  let busy = $state(false)
  let note = $state<{ text: string; bad: boolean } | null>(null)
  let more = $state<string[]>([])

  async function replace(f: File | null) {
    if (!f) return
    busy = true; more = []; note = { text: 'reading…', bad: false }
    try {
      const fd = new FormData(); fd.append('file', f)
      const r = await api.replaceCollision(id, fd)
      const names = Object.keys(r.collision.surfaces).map(s => s.replace(' (foul)', ''))
      const text = `Replaced. Surfaces: ${[...new Set(names)].join(', ')}.`
      const others = await app.withOthers(id, copies, onchanged)
      note = { text: text + others, bad: false }
      more = r.collision.notes
    } catch (e: any) { note = { text: e.message, bad: true } } finally { busy = false }
  }
</script>

<h3>Walls and ground</h3>
<p class="dim small">What the ball and the players meet. It is separate from the model above: a fence that is only in the model doesn't stop the ball.</p>
<div class="row">
  <label class="btn" class:off={busy}>Replace walls and ground… <input type="file" accept=".glb" hidden disabled={busy} onchange={e => { const el = e.target as HTMLInputElement; replace(el.files?.[0] ?? null); el.value = '' }}></label>
  <a class="btn" href={urls.collisionGlb(id)}>Download walls and ground (.glb)</a>
  {#if note}<span class="small {note.bad ? 'warn' : 'ok'}">{note.text}</span>{/if}
</div>
{#if more.length}<ul class="small">{#each more as m}<li>{m}</li>{/each}</ul>{/if}
<details class="small">
  <summary class="dim">How to make walls and ground</summary>
  <p>Use the same file as for the model, or a simpler one. The name of each material says what the surface is. Other words in the name are fine, such as "brick wall".</p>
  <table>
    <tbody>
      <tr><td>grass, dirt, rough, water</td><td>ground, which is solid from above</td></tr>
      <tr><td>wall</td><td>a fence. Players with the skill can climb it.</td></tr>
      <tr><td>unclimbable wall</td><td>a fence that nobody can climb</td></tr>
      <tr><td>structure</td><td>stands, roofs and everything behind the fence. A fair fly ball that lands on it is a home run. It doesn't stop fielders in fair ground, so use a wall for that.</td></tr>
      <tr><td>foul pole</td><td>a fly ball that hits it is a home run</td></tr>
      <tr><td>pit, pit wall</td><td>a hole and its sides. A ball that rolls in is a ground-rule double, and a fair fly ball into it is a home run.</td></tr>
      <tr><td>chain chomp hazard</td><td>stops the ball, as a wall does</td></tr>
      <tr><td>no collision</td><td>left out, so the ball goes through</td></tr>
    </tbody>
  </table>
  <p>Foul ground is worked out from the place. Walls are solid on both sides, unless Backface Culling is on for the material in Blender. Then only the front is solid.</p>
  <p>A unit is a meter in Blender. The bases, the mound, the foul lines and the places where fielders start can't be moved. The center fielder starts 76 units from home, so put the fence well behind that. In fair ground, fielders walk through walls that are less than 70 units from home. Runners walk through walls everywhere, and a throw goes through walls for its first third of a second.</p>
  <p>To see the result, turn on "collision" above the model.</p>
</details>

<style>
  .off { opacity: .5; pointer-events: none; }
  h3 { margin: 18px 0 4px; }
  ul { margin: 6px 0 0; padding-left: 18px; }
  details { margin-top: 8px; max-width: 72ch; }
  summary { cursor: pointer; }
  p { margin: 6px 0; }
  td { padding: 2px 14px 2px 0; vertical-align: top; }
  td:first-child { white-space: nowrap; }
</style>
