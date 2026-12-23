<script lang="ts">
  // Everything the user changed: files and values, each with its own Restore, and one Restore everything.
  import { api, KIND_LABEL } from './api'
  import { app } from './state.svelte'
  import { to } from './router.svelte'

  let busy = $state(false)
  let err = $state('')
  let confirming = $state(false)
  $effect(() => { if (app.undos) err = '' })   // it was about what Undo changed

  const files = $derived(app.editedFiles.map(id => {
    const e = app.entries.get(id) ?? null
    return {
      id,
      name: e ? app.nameOf(e) : `File ${id}`,
      owner: e ? app.ownerOf(e)?.label ?? '' : '',
      kind: e ? (e.category || KIND_LABEL[e.kind] || e.kind) : '',
    }
  }))
  const tables = $derived(app.modifiedTables.map(k => {
    const t = app.tables.find(x => x.key === k) ?? null
    return { key: k, name: t ? (t.title ?? t.name) : k, group: t?.group ?? '' }
  }))
  const clones = $derived(app.clones)
  const added = $derived([...app.entries.values()].filter(e => e.archive === 'added').length)
  const any = $derived(app.changes > 0)
  const plural = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`

  // Runs one restore, then reads the changes again.
  async function run(fn: () => Promise<unknown>) {
    busy = true; err = ''
    try {
      await fn()
      await app.edited()
    } catch (e: any) { err = e.message } finally { busy = false }
  }

  const undoClone = (slot: number) => async () => { await api.restoreCharacter(slot); await app.cloned() }

  // Restores everything. One that fails is left in the list, and the rest still run.
  async function restoreAll() {
    busy = true; err = ''
    try { await app.together('Restore everything', restoreEach) } catch (e: any) { err = e.message }
    // the edits are one step only now
    await app.edited().catch(() => {})
    busy = false
    confirming = false
  }
  async function restoreEach() {
    const hadClones = app.clones.length > 0
    let why = ''
    const attempt = async (fn: () => Promise<unknown>) => { try { await fn() } catch (e: any) { why = e.message } }
    for (const id of [...app.editedFiles]) {
      // restoring a file restores its second copy too, so that one can be done already
      let left = [id]
      await attempt(async () => { left = (await api.modified()).edited })
      if (left.includes(id)) await attempt(() => api.restoreEntry(id))
    }
    for (const k of [...app.modifiedTables]) await attempt(() => api.restoreTable(k))
    // a clone that another one uses can only go after it
    let slots = app.clones.map(c => c.slot)
    for (let n = -1; slots.length && slots.length !== n;) {
      n = slots.length
      const left: number[] = []
      for (const s of slots) { try { await api.restoreCharacter(s) } catch (e: any) { left.push(s); why = e.message } }
      slots = left
    }
    await attempt(() => (hadClones ? app.cloned() : app.edited()))
    if (app.changes) err = `${plural(app.changes, 'change', 'changes')} could not be restored. ${why}`
  }
</script>

<div class="page">
  <div class="pagehead">
    <div>
      <h1>Changes</h1>
      {#if any}<p class="dim">{plural(files.length, 'file', 'files')} and {plural(tables.length, 'table of values', 'tables of values')} changed{clones.length ? `, ${plural(clones.length, 'character cloned', 'characters cloned')}` : ''}.</p>{/if}
    </div>
    {#if any}
      <div class="row">
        {#if confirming}
          <span>Every file and value goes back to the original. Undo brings your changes back until you close the editor.</span>
          <button class="danger" onclick={restoreAll} disabled={busy}>Restore everything</button>
          <button onclick={() => (confirming = false)} disabled={busy}>Cancel</button>
        {:else}
          <button class="danger" onclick={() => (confirming = true)} disabled={busy}>Restore everything</button>
        {/if}
      </div>
    {/if}
  </div>

  {#if err}<p class="warn">{err}</p>{/if}

  {#if added}<p class="dim">You also added {plural(added, 'file', 'files')}: <a href={to('files', 'added')}>see {added === 1 ? 'it' : 'them'}</a>. Restore everything leaves {added === 1 ? 'it' : 'them'} in place.</p>{/if}

  {#if !any}
    <p class="dim">Nothing is changed. Replace a file or edit a value and it shows up here.</p>
  {:else}
    {#if files.length}
      <section class="block">
        <h2>Files</h2>
        <table>
          <thead><tr><th>File</th><th>Owner</th><th>Kind</th><th></th></tr></thead>
          <tbody>
            {#each files as f (f.id)}
              <tr>
                <td><a href={to('file', f.id)}>{f.name}</a></td>
                <td class="dim">{f.owner}</td>
                <td class="dim">{f.kind}</td>
                <td><button class="danger" onclick={() => run(() => api.restoreEntry(f.id))} disabled={busy}>Restore</button></td>
              </tr>
            {/each}
          </tbody>
        </table>
      </section>
    {/if}

    {#if clones.length}
      <section class="block">
        <h2>Cloned characters</h2>
        <table>
          <thead><tr><th>Slot</th><th>Plays as</th><th></th></tr></thead>
          <tbody>
            {#each clones as c (c.slot)}
              <tr>
                <td>{c.name}</td>
                <td>{c.clone_of_name}</td>
                <td><button class="danger" onclick={() => run(undoClone(c.slot))} disabled={busy}>Restore</button></td>
              </tr>
            {/each}
          </tbody>
        </table>
      </section>
    {/if}

    {#if tables.length}
      <section class="block">
        <h2>Values</h2>
        <table>
          <thead><tr><th>Table</th><th>Group</th><th></th></tr></thead>
          <tbody>
            {#each tables as t (t.key)}
              <tr>
                <td><a href={to('values', t.key)}>{t.name}</a></td>
                <td class="dim">{t.group}</td>
                <td><button class="danger" onclick={() => run(() => api.restoreTable(t.key))} disabled={busy}>Restore</button></td>
              </tr>
            {/each}
          </tbody>
        </table>
      </section>
    {/if}
  {/if}
</div>
