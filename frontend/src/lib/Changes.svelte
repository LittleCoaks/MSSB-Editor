<script lang="ts">
  // Everything the user changed: files and values, each with its own Restore, and one Restore everything.
  import { api, KIND_LABEL } from './api'
  import { app } from './state.svelte'
  import { to } from './router.svelte'

  let busy = $state(false)
  let err = $state('')
  let confirming = $state(false)

  const files = $derived(app.modified.map(id => {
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
  const any = $derived(files.length + tables.length > 0)
  const plural = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`

  // Runs one restore, then reads the changes again.
  async function run(fn: () => Promise<unknown>) {
    busy = true; err = ''
    try {
      await fn()
      await app.edited()
    } catch (e: any) { err = e.message } finally { busy = false }
  }

  // Restores every file and table. One that fails is counted, and the rest still run.
  async function restoreAll() {
    busy = true; err = ''
    let failed = 0
    const ids = [...app.modified], keys = [...app.modifiedTables]
    for (const id of ids) {
      try { await api.restoreEntry(id) } catch { failed++ }
    }
    for (const k of keys) {
      try { await api.restoreTable(k) } catch { failed++ }
    }
    try { await app.edited() } catch (e: any) { err = e.message }
    busy = false
    confirming = false
    if (failed) err = `${plural(failed, 'change', 'changes')} could not be restored.`
  }
</script>

<div class="page">
  <div class="pagehead">
    <div>
      <h1>Changes</h1>
      {#if any}<p class="dim">{plural(files.length, 'file', 'files')} and {plural(tables.length, 'table of values', 'tables of values')} changed.</p>{/if}
    </div>
    {#if any}
      <div class="row">
        {#if confirming}
          <span>Your changes are lost. Replace them again if you want them back.</span>
          <button class="danger" onclick={restoreAll} disabled={busy}>Restore everything</button>
          <button onclick={() => (confirming = false)} disabled={busy}>Cancel</button>
        {:else}
          <button class="danger" onclick={() => (confirming = true)} disabled={busy}>Restore everything</button>
        {/if}
      </div>
    {/if}
  </div>

  {#if err}<p class="warn">{err}</p>{/if}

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
