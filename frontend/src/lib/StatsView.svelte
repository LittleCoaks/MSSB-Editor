<script lang="ts">
  // Character stats, chemistry and line-ups. Whole tables are text; only the row being edited becomes inputs.
  // With `only`, one character as labelled groups.
  import { api, type RosterData, type StatRow } from './api'
  import { app } from './state.svelte'
  import { register } from './unsaved.svelte'
  import { onMount } from 'svelte'

  let { entry, only }: { entry: number; only?: number } = $props()

  let d = $state<RosterData | null>(null)
  let view = $state<'stats' | 'chem' | 'lineups'>('stats')
  let sel = $state<number | null>(null)
  let editRow = $state<number | null>(null)   // the one character whose cells are inputs
  let chemOpen = $state(false)                 // one-character view: the chemistry inputs
  let drafts = $state<Record<string, string>>({})   // "row|field" -> text typed
  let err = $state('')
  let busy = $state(false)

  async function load() {
    const cur = entry
    try {
      const r = await api.rosterData(cur)
      if (cur === entry) d = r
    } catch (e: any) { if (cur === entry) err = e.message }
  }
  $effect(() => {
    void entry
    d = null; sel = null; editRow = null; chemOpen = false; drafts = {}; err = ''
    load()
  })
  let undos = app.undos
  $effect(() => { if (app.undos !== undos) { undos = app.undos; load() } })

  // [field on the row, short heading, plain label]. class_name shows the class name and is saved as character_class.
  const COLS: [string, string, string][] = [
    ['class_name', 'class', 'Class'], ['captain', 'capt.', 'Team captain'],
    ['batting_bar', 'bat', 'Batting bar (menus, 0 to 10)'], ['pitching_bar', 'pitch', 'Pitching bar (menus, 0 to 10)'],
    ['running_bar', 'run', 'Running bar (menus, 0 to 10)'], ['fielding_bar', 'field', 'Fielding bar (menus, 0 to 10)'],
    ['slap_contact', 'slap ct', 'Slap hit contact size'], ['charge_contact', 'chg ct', 'Charge hit contact size'],
    ['slap_power', 'slap pw', 'Slap hit power'], ['charge_power', 'chg pw', 'Charge hit power'], ['bunting_contact', 'bunt', 'Bunting contact size'],
    ['trajectory_push_pull', 'push', 'Hit direction'], ['trajectory_high_low', 'high', 'Hit height'],
    ['speed', 'speed', 'Running speed'], ['throwing_arm', 'arm', 'Throwing arm strength'], ['weight', 'wt', 'Weight'],
    ['curve_ball_speed', 'curve spd', 'Curve ball speed'], ['fast_ball_speed', 'fast spd', 'Fast ball speed'],
    ['cursed_ball', 'cursed', 'Cursed ball'], ['curve', 'curve', 'Curve'], ['curve_control', 'ctrl', 'Curve control'],
    ['batting_stance', 'bats', 'Bats'], ['fielding_arm', 'throws', 'Throws'],
    ['captain_star_hit_pitch', 'capt★', 'Captain star hit or pitch'], ['star_swing', '★swing', 'Star swing'], ['star_pitch', '★pitch', 'Star pitch'],
  ]
  const CLASSES = ['balance', 'power', 'speed', 'technique']
  // Stats that are a choice, saved as its place in the list. The decomp's enums have the same order,
  // except for the star pitches: their names are from what the pitching code does with 1, 2 and 3.
  const CHOICES: Record<string, string[]> = {
    captain: ['No', 'Yes'], batting_stance: ['Right', 'Left'], fielding_arm: ['Right', 'Left'],
    trajectory_push_pull: ['Neutral', 'Pull', 'Push'], trajectory_high_low: ['Level', 'High', 'Low'],
    captain_star_hit_pitch: ['None', 'Mario', 'Luigi', 'Wario', 'Waluigi', 'Donkey Kong', 'Diddy Kong', 'Bowser', 'Bowser Jr.', 'Yoshi', 'Birdo', 'Peach', 'Daisy'],
    star_swing: ['None', 'Pop fly', 'Grounder', 'Line drive'], star_pitch: ['None', 'Breaking ball', 'Fastball', 'Change-up'],
  }
  const BARS = new Set(['batting_bar', 'pitching_bar', 'running_bar', 'fielding_bar'])
  const apiField = (k: string) => k === 'class_name' ? 'character_class' : k
  const PLAIN: Record<string, string> = Object.fromEntries(COLS.map(([k, , p]) => [apiField(k), p]))
  // the one-character groups
  const GROUPS: [string, string[]][] = [
    ['General', ['character_class', 'captain', 'weight', 'batting_stance', 'fielding_arm', 'captain_star_hit_pitch', 'star_swing', 'star_pitch']],
    ['Batting', ['slap_contact', 'charge_contact', 'slap_power', 'charge_power', 'bunting_contact', 'trajectory_push_pull', 'trajectory_high_low']],
    ['Pitching', ['curve_ball_speed', 'fast_ball_speed', 'cursed_ball', 'curve', 'curve_control']],
    ['Running and fielding', ['speed', 'throwing_arm']],
    ['Menu bars', ['batting_bar', 'pitching_bar', 'running_bar', 'fielding_bar']],
  ]
  const chem = (v: number) => v >= 90 ? 'good' : v <= 20 ? 'bad' : ''   // 90 and up: good chemistry; 20 and down: bad

  const one = $derived(d && only !== undefined ? d.stats.find(s => s.char_id === only) ?? null : null)

  // The number a field holds now, before any unsaved change.
  function now(p: StatRow, f: string): number {
    if (f === 'character_class') return CLASSES.indexOf(p.class_name)
    if (f === 'fielding_flags') return p.fielding_flags
    if (f.startsWith('chemistry.')) return p.chemistry[+f.slice(10)]
    return p[f]
  }
  const dk = (row: number, f: string) => row + '|' + f
  // the text an input shows: the draft if there is one, else the saved number
  function shown(p: StatRow, f: string): string {
    const k = dk(p.char_id, f)
    return k in drafts ? drafts[k] : String(now(p, f))
  }
  // The whole number a draft means, or null when it is empty, not whole, or out of range.
  function check(f: string, s: string): number | null {
    if (s.trim() === '') return null
    const n = Number(s)
    if (!Number.isInteger(n)) return null
    if (f === 'character_class') return n >= 0 && n <= 3 ? n : null
    const max = BARS.has(f) ? 10 : f === 'fielding_flags' ? 65535 : 255
    return n >= 0 && n <= max ? n : null
  }
  function setDraft(row: number, f: string, s: string) { drafts[dk(row, f)] = s }
  // The choices of a stat as <option>s. A value outside the choices stays a number option, so nothing is lost.
  function choiceOptions(p: StatRow, f: string): [string, string][] {
    const names = CHOICES[f]
    const out: [string, string][] = names.map((n, i) => [String(i), n])
    const v = now(p, f)
    if (!Number.isInteger(v) || v < 0 || v >= names.length) out.push([String(v), String(v)])
    return out
  }
  const choiceName = (p: StatRow, f: string) => CHOICES[f][now(p, f)] ?? String(now(p, f))
  // '' for a plain value, 'edited' for a changed draft, 'bad' for one that is not allowed
  function mark(p: StatRow, f: string): '' | 'edited' | 'bad' {
    const k = dk(p.char_id, f)
    if (!(k in drafts)) return ''
    const v = check(f, drafts[k])
    if (v === null) return 'bad'
    return v === now(p, f) ? '' : 'edited'
  }

  // Bit i of fielding_flags is ability i. Unassigned bits are left as they are.
  function flagsNow(p: StatRow): number {
    const k = dk(p.char_id, 'fielding_flags')
    return k in drafts ? Number(drafts[k]) || 0 : p.fielding_flags
  }
  function toggleAbility(p: StatRow, bit: number) {
    setDraft(p.char_id, 'fielding_flags', String(flagsNow(p) ^ (1 << bit)))
  }

  const edits = $derived.by(() => {
    const out: { row: number; field: string; value: number | null }[] = []
    if (!d) return out
    for (const [k, s] of Object.entries(drafts)) {
      const [r, f] = k.split('|')
      const p = d.stats.find(x => x.char_id === +r)
      if (!p) continue
      const v = check(f, s)
      if (v !== null && v === now(p, f)) continue
      out.push({ row: +r, field: f, value: v })
    }
    return out
  })
  const bad = $derived(edits.filter(e => e.value === null).length)

  // true when saved (or nothing to save); false keeps the edits and shows why
  async function save(): Promise<boolean> {
    if (!d || !edits.length) return true
    if (bad) { err = `${bad} ${bad === 1 ? 'edit' : 'edits'} can't be saved.`; return false }
    busy = true; err = ''
    try {
      await api.saveStats(entry, edits.map(e => ({ row: e.row, field: e.field, value: e.value as number })))
      drafts = {}
      await app.edited()
      await load()
      return true
    } catch (e: any) { err = e.message; return false } finally { busy = false }
  }
  function cancel() { drafts = {}; err = '' }
  onMount(() => register({ count: () => edits.length, save, discard: () => { drafts = {} } }))

  const teammates = $derived(one && d ? d.names.map((name, i) => ({ name, v: now(one, 'chemistry.' + i) })) : [])
</script>

{#snippet abilityBoxes(p: StatRow, names: string[])}
  <div class="abilities">
    {#each names as name, i}
      {#if !name.startsWith('unassigned')}
        <label class="ab">
          <input type="checkbox" checked={!!((flagsNow(p) >> i) & 1)} disabled={!app.canEditFile(entry)} onchange={() => toggleAbility(p, i)} />
          {name}
        </label>
      {/if}
    {/each}
  </div>
{/snippet}

{#snippet fieldInput(p: StatRow, f: string)}
  {#if !app.canEditFile(entry)}
    <span>{f === 'character_class' ? p.class_name : CHOICES[f] ? choiceName(p, f) : now(p, f)}</span>
  {:else if f === 'character_class'}
    <select class:edited={mark(p, f) === 'edited'} value={shown(p, f)} aria-label={PLAIN[f]}
      onchange={(e) => setDraft(p.char_id, f, e.currentTarget.value)}>
      {#each CLASSES as c, i}<option value={String(i)}>{c}</option>{/each}
    </select>
  {:else if CHOICES[f]}
    <select class:edited={mark(p, f) === 'edited'} value={shown(p, f)} aria-label={PLAIN[f]}
      onchange={(e) => setDraft(p.char_id, f, e.currentTarget.value)}>
      {#each choiceOptions(p, f) as [v, label]}<option value={v}>{label}</option>{/each}
    </select>
  {:else}
    <input type="number" class="num" class:edited={mark(p, f) === 'edited'} class:invalid={mark(p, f) === 'bad'}
      min="0" max={BARS.has(f) ? 10 : 255} value={shown(p, f)} aria-label={PLAIN[f] ?? f}
      oninput={(e) => setDraft(p.char_id, f, e.currentTarget.value)} />
  {/if}
{/snippet}

<div class="stats-view">
{#if !d}
  {#if err}<p class="warn small">{err}</p>{:else}<div class="dim">Loading…</div>{/if}
{:else if only !== undefined}
  {#if one}
    <div class="one">
      {#each GROUPS as [title, fields]}
        <section class="group">
          <h3>{title}</h3>
          {#each fields as f}
            <div class="fld">
              <span class="lab">{PLAIN[f]}</span>
              {@render fieldInput(one, f)}
            </div>
          {/each}
        </section>
      {/each}

      <section class="group">
        <h3>Abilities</h3>
        {@render abilityBoxes(one, d.abilities)}
      </section>

      <section class="group">
        <h3>Chemistry</h3>
        <p class="small">
          <span class="good">Good with:</span> {teammates.filter(t => t.v >= 90).map(t => t.name).join(', ') || 'nobody'}<br />
          <span class="bad">Bad with:</span> {teammates.filter(t => t.v <= 20).map(t => t.name).join(', ') || 'nobody'}
        </p>
        {#if app.canEditFile(entry)}
          <button onclick={() => (chemOpen = !chemOpen)}>{chemOpen ? 'Close chemistry' : 'Edit chemistry'}</button>
        {/if}
        {#if chemOpen && app.canEditFile(entry)}
          <div class="chemgrid">
            {#each teammates as t, i}
              <label class="fld">
                <span class="lab">{t.name}</span>
                <input type="number" class="num" class:edited={mark(one, 'chemistry.' + i) === 'edited'} class:invalid={mark(one, 'chemistry.' + i) === 'bad'}
                  min="0" max="255" value={shown(one, 'chemistry.' + i)} oninput={(e) => setDraft(one.char_id, 'chemistry.' + i, e.currentTarget.value)} />
              </label>
            {/each}
          </div>
        {/if}
      </section>
    </div>
  {:else}
    <div class="dim">No character in this slot.</div>
  {/if}
{:else}
  <div class="row" style="margin-bottom:8px">
    <button class:on={view === 'stats'} onclick={() => (view = 'stats')}>Stats ({d.stats.length})</button>
    <button class:on={view === 'chem'} onclick={() => (view = 'chem')}>Chemistry</button>
    <button class:on={view === 'lineups'} onclick={() => (view = 'lineups')}>Line-ups ({d.lineups.length})</button>
  </div>
  {#if view === 'stats'}
    <p class="dim" style="margin:0 0 8px">One row per character, in roster order. The four bar columns are the stat bars the menus draw, 0 to 10.{#if app.canEditFile(entry)} Press Edit on a row to change it. Click a row for its fielding abilities.{:else} Click a row for its fielding abilities.{/if}</p>
    <details class="block small">
      <summary class="dim">Details</summary>
      <p class="dim">Each row is 160 bytes, the layout of the decomp's CharacterStats. The numbers are the raw values.</p>
    </details>
    <div style="overflow:auto">
      <table class="stats">
        <thead><tr><th>#</th><th class="l">character</th>{#each COLS as [, h, plain]}<th title={plain}>{h}</th>{/each}{#if app.canEditFile(entry)}<th></th>{/if}</tr></thead>
        <tbody>
          {#each d.stats as p (p.char_id)}
            <tr class:sel={sel === p.char_id} class:editing={editRow === p.char_id} tabindex="0"
              onclick={() => { if (editRow !== p.char_id) sel = sel === p.char_id ? null : p.char_id }}
              onkeydown={e => { if (e.key === 'Enter' && e.target === e.currentTarget && editRow !== p.char_id) sel = sel === p.char_id ? null : p.char_id }}>
              <td class="dim">{p.char_id}</td><td class="l nowrap">{p.name}</td>
              {#each COLS as [k, , plain]}
                {@const f = apiField(k)}
                <td>
                  {#if editRow === p.char_id}
                    {#if k === 'class_name'}
                      <select class:edited={mark(p, f) === 'edited'} value={shown(p, f)} aria-label={plain}
                        onclick={(e) => e.stopPropagation()} onchange={(e) => setDraft(p.char_id, f, e.currentTarget.value)}>
                        {#each CLASSES as c, i}<option value={String(i)}>{c}</option>{/each}
                      </select>
                    {:else if CHOICES[f]}
                      <select class:edited={mark(p, f) === 'edited'} value={shown(p, f)} aria-label={plain}
                        onclick={(e) => e.stopPropagation()} onchange={(e) => setDraft(p.char_id, f, e.currentTarget.value)}>
                        {#each choiceOptions(p, f) as [v, label]}<option value={v}>{label}</option>{/each}
                      </select>
                    {:else}
                      <input type="number" class="num" class:edited={mark(p, f) === 'edited'} class:invalid={mark(p, f) === 'bad'}
                        min="0" max={BARS.has(f) ? 10 : 255} value={shown(p, f)} aria-label={plain}
                        onclick={(e) => e.stopPropagation()} oninput={(e) => setDraft(p.char_id, f, e.currentTarget.value)} />
                    {/if}
                  {:else if k === 'class_name'}{p.class_name}{:else if CHOICES[f]}{choiceName(p, f)}{:else}{p[k]}{/if}
                </td>
              {/each}
              {#if app.canEditFile(entry)}
                <td>
                  <button class="small" onclick={(e) => { e.stopPropagation(); editRow = editRow === p.char_id ? null : p.char_id; sel = p.char_id }}>
                    {editRow === p.char_id ? 'Done' : 'Edit'}
                  </button>
                </td>
              {/if}
            </tr>
            {#if sel === p.char_id}
              <tr class="detail"><td colspan={COLS.length + (app.canEditFile(entry) ? 3 : 2)}>
                <b>{p.name}</b> · fielding abilities:
                {#if editRow === p.char_id}
                  {@render abilityBoxes(p, d.abilities)}
                {:else}
                  {p.fielding_abilities.length ? p.fielding_abilities.join(', ') : 'none'}
                {/if}
                <details class="small">
                  <summary class="dim">Details</summary>
                  Fielding flags 0x{flagsNow(p).toString(16)}{#if p.spare.replace(/0/g, '')} · spare bytes: <code>{p.spare}</code>{/if}
                </details>
              </td></tr>
            {/if}
          {/each}
        </tbody>
      </table>
    </div>
  {:else if view === 'chem'}
    <p class="dim" style="margin:0 0 8px">Each character's chemistry with every teammate, in roster order. 90 and up is good chemistry (green), 20 and down is bad (red).{#if app.canEditFile(entry)} Press Edit on a row to change it.{/if}</p>
    <div style="overflow:auto">
      <table class="chem">
        <thead><tr><th></th>{#each d.stats as q}<th title={q.name}><div class="rot">{q.name}</div></th>{/each}</tr></thead>
        <tbody>
          {#each d.stats as p (p.char_id)}
            <tr class:editing={editRow === p.char_id}>
              <th class="l nowrap">
                {p.name}
                {#if app.canEditFile(entry)}<button class="small" onclick={() => (editRow = editRow === p.char_id ? null : p.char_id)}>{editRow === p.char_id ? 'Done' : 'Edit'}</button>{/if}
              </th>
              {#each p.chemistry as v, i}
                {#if editRow === p.char_id}
                  {@const f = 'chemistry.' + i}
                  <td>
                    <input type="number" class="cellnum" class:edited={mark(p, f) === 'edited'} class:invalid={mark(p, f) === 'bad'}
                      min="0" max="255" value={shown(p, f)} aria-label="{p.name} with {d.names[i]}"
                      oninput={(e) => setDraft(p.char_id, f, e.currentTarget.value)} />
                  </td>
                {:else}
                  <td class={chem(v)} title="{p.name} with {d.names[i]}">{v}</td>
                {/if}
              {/each}
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {:else}
    <p class="dim" style="margin:0 0 8px">Preset line-ups: the characters in each group, in the order the game reads them. Line-ups are not editable here.</p>
    <details class="block small">
      <summary class="dim">Details</summary>
      <p class="dim">Each record is 18 bytes: up to nine character numbers, then nine bytes that are always 0x0A. Which menu reads them has not been traced in the code.</p>
    </details>
    <table class="lineups">
      <thead><tr><th>#</th><th class="l">members</th><th>tail</th></tr></thead>
      <tbody>
        {#each d.lineups as l}
          <tr><td class="dim">{l.n}</td><td class="l">{l.members.map(m => d!.names[m] ?? m).join(', ')}{#if !l.members.length}<span class="dim">(empty)</span>{/if}</td><td class="dim"><code>{l.tail}</code></td></tr>
        {/each}
      </tbody>
    </table>
  {/if}
{/if}

{#if edits.length}
  <div class="savebar">
    <span>{edits.length} {edits.length === 1 ? 'edit' : 'edits'} not saved</span>
    {#if bad}<span class="warn">{bad} {bad === 1 ? 'value is' : 'values are'} not a whole number in range</span>{/if}
    <button class="primary" onclick={save} disabled={busy || bad > 0}>Save</button>
    <button onclick={cancel} disabled={busy}>Cancel</button>
  </div>
{/if}
{#if err && d}<p class="warn small">{err}</p>{/if}
</div>

<style>
  table { border-collapse: collapse; font-size: 12px; }
  th, td { padding: 2px 5px; border-bottom: 1px solid var(--line); text-align: right; font-variant-numeric: tabular-nums; }
  th { color: var(--dim); font-weight: normal; white-space: nowrap; }
  .l { text-align: left; }
  .nowrap { white-space: nowrap; }
  .stats tbody tr { cursor: pointer; }
  .stats tbody tr:hover td { background: var(--panel); }
  .stats tr.sel td { background: var(--panel); }
  .stats tr.editing td { background: var(--panel2); cursor: default; }
  .stats tr.detail td { text-align: left; }
  .chem td { font-size: 10px; padding: 1px 3px; }
  .chem td.good { color: #7ccf7c; }
  .chem td.bad { color: #e07070; }
  .rot { writing-mode: vertical-rl; transform: rotate(180deg); font-size: 10px; white-space: nowrap; }
  button.on { border-color: var(--acc); color: var(--fg); }
  button.small { padding: 1px 7px; font-size: 11px; }
  .num { width: 56px; text-align: right; font: inherit; background: var(--bg); color: var(--fg); border: 1px solid var(--line); border-radius: 4px; padding: 1px 3px; }
  .cellnum { width: 40px; font-size: 10px; background: var(--bg); color: var(--fg); border: 1px solid var(--line); border-radius: 3px; padding: 0 2px; }
  select { font-size: 12px; padding: 1px 3px; }
  .edited { background: var(--sel) !important; border-color: var(--acc) !important; }
  .invalid { border-color: var(--warn) !important; background: #3a2226 !important; }
  .one { display: grid; gap: 14px; max-width: 520px; }
  .group h3 { margin-top: 4px; }
  .fld { display: flex; align-items: center; justify-content: space-between; gap: 10px; padding: 2px 0; border-bottom: 1px solid var(--line); }
  .lab { color: var(--dim); }
  .abilities { display: grid; grid-template-columns: repeat(auto-fill, minmax(150px, 1fr)); gap: 4px 12px; }
  .ab { display: flex; align-items: center; gap: 6px; }
  .chemgrid { display: grid; grid-template-columns: repeat(auto-fill, minmax(220px, 1fr)); gap: 2px 12px; margin-top: 8px; }
  .good { color: #7ccf7c; }
  .savebar { position: sticky; bottom: 0; display: flex; gap: 10px; align-items: center; flex-wrap: wrap; margin-top: 12px; padding: 10px 12px; background: var(--panel2); border: 1px solid var(--line); border-radius: var(--radius); }
  .warn { color: var(--warn); }
  .small { font-size: 12px; }
</style>
