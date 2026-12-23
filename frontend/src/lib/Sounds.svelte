<script lang="ts">
  // Every sound-effect group of the game: the groups down the side, one group's sounds as a compact
  // list with a single player (SoundList). The open group is the page's id, so Back works.
  import { untrack } from 'svelte'
  import { api, type EntryDetail, type SoundGroup } from './api'
  import { app } from './state.svelte'
  import { router, to } from './router.svelte'
  import SoundList from './SoundList.svelte'

  let groups = $state<SoundGroup[]>([])
  let d = $state<EntryDetail | null>(null)
  let err = $state('')
  let q = $state('')

  async function load() {
    try { groups = (await api.sounds()).groups; err = '' } catch (e: any) { err = e.message }
  }
  $effect(() => { app.game; app.version; load() })

  const wanted = $derived(router.id ? +router.id : null)
  // the open group, else the first game group
  const current = $derived.by(() => {
    if (groups.some(g => g.entry === wanted)) return wanted
    return groups.find(g => !g.character)?.entry ?? groups[0]?.entry ?? null
  })
  $effect(() => {
    const id = current
    if (id === null) return
    let alive = true
    void app.version   // Restore on the Changes page changes the sounds too
    if (untrack(() => d?.id) !== id) d = null
    err = ''
    api.entry(id).then(x => { if (alive) d = x }).catch((e: any) => { if (alive) err = e.message })
    return () => { alive = false }
  })

  const shown = $derived(groups.filter(g => !q || g.name.toLowerCase().includes(q.toLowerCase())))
  const general = $derived(shown.filter(g => !g.character && !g.stadium))
  const parks = $derived(shown.filter(g => g.stadium))
  const voices = $derived(shown.filter(g => g.character).sort((a, b) => a.name.localeCompare(b.name)))
  const cur = $derived(groups.find(g => g.entry === current))
  // a voice group belongs to a character: link to that character's page
  const character = $derived(cur?.character ? app.roster.find(c => c.name === cur.character) ?? null : null)
</script>

<div class="page">
  <h1>Sounds</h1>
  <div class="split">
    <aside>
      <input placeholder="find a group…" bind:value={q} style="width:100%;margin-bottom:8px">
      {#each [['Game sounds', general], ['Stadiums', parks], ['Character voices', voices]] as [title, list]}
        {#if (list as SoundGroup[]).length}
          <div class="lbl">{title}</div>
          <ul>
            {#each list as SoundGroup[] as g (g.entry)}
              <li class:on={g.entry === current}>
                <a href={to('sounds', g.entry)}>
                  <span class="nm" title={g.name}>{g.name}</span><span class="dim sub">{g.sfx ? `${g.sfx} sounds` : `${g.samples} samples`}</span>
                </a>
              </li>
            {/each}
          </ul>
        {/if}
      {/each}
    </aside>
    <section>
      {#if err}<div class="card warn">{err}</div>
      {:else if !d || !cur}<div class="dim">loading…</div>
      {:else}
        <header>
          <h2>{cur.name}</h2>
          <span class="dim">{cur.sfx} sound effects · {cur.samples} samples · {cur.seconds} s of audio · <a href={to('file', cur.entry)}>open file</a>{#if character} · <a href={to('characters', character.id)}>{character.name}’s page</a>{/if}</span>
        </header>
        <SoundList entry={d.id} audio={d.audio} sfx={d.sfx} group={d.group} onchanged={() => app.edited()} />
      {/if}
    </section>
  </div>
</div>

<style>
  .page { flex: 1; min-height: 0; display: flex; flex-direction: column; }
  h1 { flex: none; }
  .split { flex: 1; display: flex; min-height: 0; border-top: 1px solid var(--line); margin-top: 8px; }
  aside { width: 240px; flex: none; overflow: auto; border-right: 1px solid var(--line); padding: 10px; background: var(--panel); }
  aside ul { list-style: none; margin: 0 0 10px; padding: 0; }
  aside li a { display: flex; justify-content: space-between; align-items: baseline; gap: 8px; padding: 5px 8px; border-radius: 6px; color: var(--fg); }
  aside li a:hover { background: var(--panel2); text-decoration: none; }
  aside li.on a { background: var(--sel); }
  .lbl { color: var(--dim); font-size: 11px; text-transform: uppercase; letter-spacing: .05em; margin: 6px 8px 4px; }
  .nm { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .sub { font-size: 11px; white-space: nowrap; }
  section { flex: 1; min-width: 0; overflow: auto; padding: 16px 20px; }
  header { display: flex; align-items: baseline; gap: 12px; flex-wrap: wrap; margin-bottom: 10px; }
  h2 { margin: 0; }
</style>
