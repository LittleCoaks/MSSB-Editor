<script lang="ts">
  // Puts a song made in a music program in place of one of the game's sequenced songs.
  import { onDestroy } from 'svelte'
  import { api, songPreview, urls, type Instrument, type SongPlan, type SongSettings } from './api'
  import { app } from './state.svelte'
  import { go } from './router.svelte'
  import AddedDialog from './AddedDialog.svelte'

  let { id, n, title, copies = [], onchanged, onclose }: {
    id: number; n: number; title: string; copies?: number[]
    onchanged: () => Promise<void>; onclose: () => void
  } = $props()

  let files = $state.raw<File[]>([])
  let plan = $state<SongPlan | null>(null)
  let busy = $state(false)
  let err = $state('')
  let done = $state('')

  // the settings as the page shows them
  interface Row { use: boolean; instrument: string; volume: string; pan: string; reverb: string; bar: number; beat: number }
  let rows = $state<Row[]>([])
  let tempo = $state<'file' | 'original' | 'own'>('file')
  let bpm = $state(120)
  let loop = $state<'none' | 'file' | 'original' | 'own'>('none')
  let start = $state({ bar: 1, beat: 1 })
  let end = $state({ bar: 2, beat: 1 })

  let player: HTMLAudioElement | undefined = $state()
  let sound = $state('')          // what is playing
  let source = $state('')
  let asked = 0
  const free = () => { if (source.startsWith('blob:')) URL.revokeObjectURL(source) }
  onDestroy(free)

  const bar = $derived(plan?.bar ?? 4)
  const place = (q: number) => ({ bar: Math.floor(q / bar + 1e-6) + 1, beat: +((q % bar) + 1).toFixed(3) })
  const quarters = (p: { bar: number; beat: number }) => ((p.bar || 1) - 1) * bar + ((p.beat || 1) - 1)
  const spot = (q: number) => { const p = place(q); return `bar ${p.bar}${p.beat === 1 ? '' : `, beat ${p.beat}`}` }
  const key = (i: Instrument) => `${i.drums ? 'd' : 'i'}${i.number}`
  const label = (i: Instrument & { sound: string }) => i.drums ? `Drum kit ${i.number}` : `${i.sound} (${i.number})`
  const KEYS = ['C', 'C#', 'D', 'D#', 'E', 'F', 'F#', 'G', 'G#', 'A', 'A#', 'B']
  const keyName = (k: number) => KEYS[k % 12] + (Math.floor(k / 12) - 1)
  const text = (v: number | null) => v === null ? '' : String(v)
  const value = (v: string) => String(v ?? '').trim() === '' ? null : Math.max(0, Math.min(127, Math.round(+v)))

  function form(only?: number) {
    const fd = new FormData()
    files.forEach((f, i) => fd.append(`file${i}`, f))
    if (plan) fd.append('settings', JSON.stringify(settings()))
    if (only !== undefined) fd.append('only', String(only))
    return fd
  }

  function settings(): SongSettings {
    return {
      parts: rows.map(r => ({
        skip: !r.use,
        instrument: r.instrument ? { number: +r.instrument.slice(1), drums: r.instrument[0] === 'd' } : null,
        volume: value(r.volume), pan: value(r.pan), reverb: value(r.reverb),
        later: Math.max(0, quarters(r)),
      })),
      tempo: tempo === 'own' ? { bpm: +bpm || 120 } : tempo,
      repeat: loop === 'own' ? { at: [quarters(start), quarters(end)] } : loop,
    }
  }

  async function pick(list: FileList | null) {
    if (!list?.length) return
    files = [...list]; plan = null; err = ''; done = ''; stop()
    busy = true
    try {
      const p = await api.songPlan(id, n, form())
      const s = p.settings
      rows = s.parts.map(x => ({
        use: !x.skip, instrument: x.instrument ? key(x.instrument) : '',
        volume: text(x.volume), pan: text(x.pan), reverb: text(x.reverb), bar: 1, beat: 1,
      }))
      tempo = s.tempo as 'file' | 'original'
      bpm = Math.round((p.tempo ?? p.original_tempo) * 100) / 100
      loop = s.repeat as 'none' | 'file' | 'original'
      plan = p
      const r = p.repeat ?? p.original_repeat ?? [0, Math.ceil(Math.max(...p.parts.map(x => x.last)) / p.bar) * p.bar]
      start = place(r[0]); end = place(r[1])
    } catch (e: any) { err = e.message } finally { busy = false }
  }

  // what the server says of the settings, after each change
  let last = ''
  $effect(() => {
    if (!plan) { last = ''; return }
    const now = JSON.stringify(settings())
    if (!last) { last = now; return }
    if (now === last) return
    last = now
    done = ''
    const t = setTimeout(async () => {
      const mine = ++asked
      try {
        const p = await api.songPlan(id, n, form())
        if (mine === asked && plan) { plan.notes = p.notes; plan.seconds = p.seconds; err = '' }
      } catch (e: any) { if (mine === asked) err = e.message }
    }, 300)
    return () => clearTimeout(t)
  })

  function stop() { player?.pause(); sound = '' }
  function play(src: string, what: string) {
    free(); source = src; sound = what
    if (player) { player.src = src; player.play().catch(() => {}) }
  }
  async function listen(what: string, only?: number) {
    if (sound === what) { stop(); return }
    err = ''; sound = what
    try { play(URL.createObjectURL(await songPreview(id, n, form(only))), what) } catch (e: any) { err = e.message; sound = '' }
  }
  function audition(i: number) {
    const v = rows[i].instrument
    if (sound === `i${i}`) { stop(); return }
    play(urls.instrument(id, +v.slice(1), v[0] === 'd'), `i${i}`)
  }

  let adding = $state(false)
  const ownName = $derived((files[0]?.name ?? '').replace(/\.[^.]*$/, '').replace(/[^A-Za-z0-9_-]+/g, '_'))
  async function add(name: string) {
    const fd = form()
    fd.append('name', name)
    const r = await api.addSong(id, n, fd)
    await app.edited()
    adding = false
    go('file', r.id!)
  }

  async function save() {
    busy = true; err = ''; done = ''
    try {
      await api.songImport(id, n, form())
      const others = await app.withOthers(id, copies, onchanged)
      done = `Replaced ${title}.${others}`
    } catch (e: any) { err = e.message } finally { busy = false }
  }
</script>

<div class="card import">
  <div class="row">
    <b>Import MIDI for {title}</b>
    <label class="btn" class:off={busy}>{files.length ? 'Choose other files…' : 'Choose MIDI files…'} <input type="file" accept=".mid,.midi,audio/midi" multiple hidden disabled={busy} onchange={e => { const el = e.target as HTMLInputElement; pick(el.files); el.value = '' }}></label>
    <span class="dim small">{files.map(f => f.name).join(', ')}</span>
    <button onclick={onclose} style="margin-left:auto">Close</button>
  </div>

  {#if plan}
    <table>
      <thead><tr><th>use</th><th>part</th><th>notes</th><th>range</th><th>instrument</th><th title="0 to 127. Empty: as in the file.">volume</th><th title="0 is left, 64 the middle and 127 right. Empty: as in the file.">pan</th><th title="0 to 127. Empty: as in the file.">reverb</th><th title="Where the file's first bar goes. For a clip that was exported from the middle of the song.">starts at bar, beat</th><th></th></tr></thead>
      <tbody>
        {#each plan.parts as p, i}
          {@const r = rows[i]}
          <tr class:off={!r.use}>
            <td><input type="checkbox" bind:checked={r.use} aria-label="use {p.name}"></td>
            <td>{p.name}</td>
            <td>{p.notes}</td>
            <td class="dim">{keyName(p.low)}–{keyName(p.high)}</td>
            <td class="ins">
              <select bind:value={r.instrument} aria-label="instrument of {p.name}">
                {#if p.programs.length}<option value="">as in the file ({p.programs.join(', ')})</option>{/if}
                {#each plan.instruments as c}<option value={key(c)}>{label(c)}</option>{/each}
              </select>
              <button disabled={!r.instrument} onclick={() => audition(i)} title="hear this instrument">{sound === `i${i}` ? '⏹' : '♪'}</button>
            </td>
            <td><input type="number" min="0" max="127" bind:value={r.volume} aria-label="volume of {p.name}"></td>
            <td><input type="number" min="0" max="127" bind:value={r.pan} aria-label="pan of {p.name}"></td>
            <td><input type="number" min="0" max="127" bind:value={r.reverb} aria-label="reverb of {p.name}"></td>
            <td class="ins"><input type="number" min="1" bind:value={r.bar} aria-label="start bar of {p.name}"> <input type="number" min="1" step="any" bind:value={r.beat} aria-label="start beat of {p.name}"></td>
            <td><button disabled={!r.use} onclick={() => listen(`p${i}`, i)} title="hear only this part">{sound === `p${i}` ? '⏹' : '▶'}</button></td>
          </tr>
        {/each}
      </tbody>
    </table>
    <div class="row">
      <label>Tempo <select bind:value={tempo}>
        {#if plan.tempo !== null}<option value="file">as in the file ({plan.tempo.toFixed(0)} bpm)</option>{/if}
        <option value="original">same as the original ({plan.original_tempo.toFixed(0)} bpm)</option>
        <option value="own">my own</option>
      </select></label>
      {#if tempo === 'own'}<label><input type="number" min="20" max="400" step="any" bind:value={bpm}> bpm</label>{/if}
      <label>Loop <select bind:value={loop}>
        <option value="none">play once</option>
        {#if plan.repeat}<option value="file">as in the file ({spot(plan.repeat[0])} to {spot(plan.repeat[1])})</option>{/if}
        {#if plan.original_repeat}<option value="original">same as the original ({spot(plan.original_repeat[0])} to {spot(plan.original_repeat[1])})</option>{/if}
        <option value="own">my own</option>
      </select></label>
      {#if loop === 'own'}
        <span>from bar <input type="number" min="1" bind:value={start.bar} aria-label="loop start bar"> beat <input type="number" min="1" step="any" bind:value={start.beat} aria-label="loop start beat"></span>
        <span>to bar <input type="number" min="1" bind:value={end.bar} aria-label="loop end bar"> beat <input type="number" min="1" step="any" bind:value={end.beat} aria-label="loop end beat"></span>
      {/if}
    </div>
    <p class="dim small">{plan.seconds.toFixed(1)} s long{loop === 'none' ? '' : ' up to the end of the loop'}. The original is {plan.original_seconds.toFixed(1)} s. A bar here has {bar} beat{bar === 1 ? '' : 's'}, and a beat is a quarter note.{loop === 'none' ? '' : ' The loop goes back when it reaches the end place, so a loop of bars 1 to 4 ends at bar 5.'}</p>
    {#if plan.notes.length}<ul class="small warn">{#each plan.notes as m}<li>{m}</li>{/each}</ul>{/if}
    <div class="row">
      <button onclick={() => listen('all')}>{sound === 'all' ? '⏹ Stop' : '▶ Listen'}</button>
      <button class="primary" disabled={busy} onclick={save}>{busy ? 'Working…' : `Replace ${title}`}</button>
      {#if app.canAdd}<button disabled={busy} onclick={() => (adding = true)} title="Keeps the game's own song, and puts this one beside it for your C code to play">Add as a new song…</button>{/if}
      {#if done}<span class="ok small">{done}</span>{/if}
    </div>
  {/if}
  {#if adding}<AddedDialog title="Add the song to the game" action="Add" name={`music/${ownName}`} onsave={add} onclose={() => (adding = false)} />{/if}
  <audio bind:this={player} controls hidden={!plan} style="width:100%;margin-top:6px" onended={() => (sound = '')}></audio>
  {#if err}<p class="warn small">{err}</p>{/if}

  <details class="small">
    <summary class="dim">How to make a song</summary>
    <ol>
      <li>Download the kit of the song you want to change. It has the MIDI file, the game's instruments and a Read me.</li>
      <li>Open the MIDI file in a music program such as Ableton Live or FL Studio, or start an empty project. Give the parts any sounds. Only the notes come back, so they needn't sound like the game.</li>
      <li>Write the music. The game has {plan ? plan.instruments.filter(i => !i.drums).length : 27} instruments, 15 parts and one drum kit. It knows volume, pan, reverb, pitch bend, the modulation wheel and tempo changes.</li>
      <li>Export MIDI. Ableton Live exports one clip at a time. Make each part one clip that starts at bar 1, export them all, and choose all the files here together. A clip that starts later gets its place under "starts at".</li>
      <li>Choose an instrument for each part and press Listen. You hear the song with the game's instruments, as it will sound in the game. If a file has "Part 3" in its name, it gets the instrument and levels of part 3 of the original.</li>
      <li>A song plays until the game moves on to the next scene, and is then faded out. The home run song gets about five seconds, for example. A loop fills the time where a scene is longer.</li>
      <li>Set the tempo and the loop, and replace the song. Undo brings the old one back.</li>
    </ol>
    {#if plan}
      <p>The drums and their note numbers:</p>
      <ul>{#each plan.instruments.filter(i => i.drums) as k}<li>Drum kit {k.number}: {k.drum_names.join(', ')}</li>{/each}</ul>
    {/if}
    <p>What the instruments are called is a guess, since the game has no names for them. The note button plays one.</p>
    <p>To hear the game's instruments while you write, load Instruments.sf2 from the kit into a SoundFont player. If you don't have one, use the WAV files in Samples: in Ableton Live, drop one on a MIDI track to get a Simpler, and set its Transpose to the number in List.txt.</p>
  </details>
</div>

<style>
  .import { margin-top: 10px; }
  .import .row { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; margin: 6px 0; }
  .small { font-size: 12px; }
  input[type='number'] { width: 58px; }
  .ins { white-space: nowrap; }
  tr.off td { opacity: .5; }
  li { margin: 3px 0; }
</style>
