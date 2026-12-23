<script lang="ts">
  // All files: every entry in the game, by folder. The folder is the page's id, so Back works.
  // The technical view adds ids, offsets, sizes on disc and the archive map.
  import { app } from './state.svelte'
  import { router, go } from './router.svelte'
  import { kindOf, isUnused } from './places'
  import { api, type EntrySummary } from './api'
  import FileList from './FileList.svelte'
  import FolderTree, { folderOf, NO_FOLDER } from './FolderTree.svelte'
  import ArchiveMap from './ArchiveMap.svelte'
  import AddedDialog from './AddedDialog.svelte'

  const TECH_KEY = 'mssb.files.technical'
  let technical = $state(readTechnical())
  $effect(() => { try { localStorage.setItem(TECH_KEY, technical ? '1' : '0') } catch { /* private mode: the choice is just not kept */ } })
  function readTechnical() { try { return localStorage.getItem(TECH_KEY) === '1' } catch { return false } }

  let filter = $state('')
  let kind = $state('')
  let archive = $state('')
  let onlyChanged = $state(false)
  let sortKey = $state<'name' | 'id' | 'offset' | 'size' | 'kind'>('name')
  let sortDesc = $state(false)
  let archiveOrder = $state(false)   // ZZZZ.dat in the order the files sit in it

  const folder = $derived(router.id)
  const all = $derived([...app.entries.values()])
  const kinds = $derived([...new Set(all.map(kindOf))].sort())
  const archives = $derived([...new Set(all.map(e => e.archive))].sort())
  const q = $derived(filter.trim().toLowerCase())
  const changed = $derived(new Set(app.modified))

  function matches(e: EntrySummary) {
    const isHex = /^0x[0-9a-f]+$/.test(q)
    return String(e.id) === q || (isHex && e.offset === parseInt(q, 16)) || app.nameOf(e).toLowerCase().includes(q)
      || e.path.toLowerCase().includes(q) || e.known.toLowerCase().includes(q) || e.label.toLowerCase().includes(q)
      || e.symbol.toLowerCase().includes(q) || e.names.some(n => n.toLowerCase().includes(q))
      || e.refs.some(r => r.toLowerCase().includes(q))
  }

  const list = $derived.by((): EntrySummary[] => {
    let l = all
    if (folder) l = l.filter(e => { const f = folderOf(e.path); return f === folder || f.startsWith(folder + '/') })
    if (kind) l = l.filter(e => kindOf(e) === kind)
    if (archive) l = l.filter(e => e.archive === archive)
    if (onlyChanged) l = l.filter(e => changed.has(e.id))
    if (q) l = l.filter(matches)
    if (technical && archiveOrder) return l.filter(e => e.archive === 'ZZZZ.dat').sort((a, b) => a.offset - b.offset)
    const key = technical ? sortKey : 'name'
    const val = (e: EntrySummary): string | number =>
      key === 'name' ? app.nameOf(e).toLowerCase() : key === 'kind' ? kindOf(e) : key === 'id' ? e.id : key === 'offset' ? e.offset : e.size
    return [...l].sort((a, b) => {
      const x = val(a), y = val(b)
      const c = typeof x === 'number' && typeof y === 'number' ? x - y : String(x).localeCompare(String(y))
      return sortDesc ? -c : c
    })
  })
  let adding = $state(false)
  async function add(name: string, file: File | null, options: Record<string, string>) {
    const fd = new FormData()
    fd.append('name', name)
    if (file) fd.append('file', file)
    for (const [k, v] of Object.entries(options)) fd.append(k, v)
    const r = await api.addFile(fd)
    await app.edited()
    adding = false
    go('file', r.id!)
  }
  const hidden = $derived(all.filter(isUnused).length)
</script>

<div class="files">
  <FolderTree paths={all.map(e => e.path)} selected={folder} onselect={f => go('files', f)} />
  <section class="list">
    <div class="toolbar">
      <input type="search" placeholder="Find by name, id, 0x offset or symbol…" bind:value={filter} class="find">
      <select bind:value={kind} title="What the file is"><option value="">all types</option>{#each kinds as k}<option value={k}>{k}</option>{/each}</select>
      <label><input type="checkbox" bind:checked={onlyChanged}> changed only</label>
      <label><input type="checkbox" bind:checked={technical}> technical view</label>
      {#if app.canAdd}<button onclick={() => adding = true} title="Puts a file of your own in the game, for your C code to load">Add a file…</button>{/if}
      <span class="dim small">{list.length} of {all.length} files{hidden ? ` · ${hidden} unused` : ''}</span>
    </div>

    {#each app.addedProblems as p}<p class="warn small problem">{p}</p>{/each}

    {#if technical}
      <div class="toolbar">
        <label>sort by
          <select bind:value={sortKey} disabled={archiveOrder}>
            <option value="name">name</option><option value="kind">kind</option><option value="id">id</option>
            <option value="offset">offset</option><option value="size">size</option>
          </select>
        </label>
        <label><input type="checkbox" bind:checked={sortDesc} disabled={archiveOrder}> descending</label>
        <label title="ZZZZ.dat in the order the files sit in it"><input type="checkbox" bind:checked={archiveOrder}> archive order</label>
        <select bind:value={archive}><option value="">all archives</option>{#each archives as a}<option value={a}>{a}</option>{/each}</select>
      </div>
      <ArchiveMap onpick={id => go('file', id)} />
    {/if}

    <FileList entries={list} {technical} empty={folder === 'added' && app.canAdd && !all.some(e => e.archive === 'added') ? 'Nothing is added yet. Add a file… puts a picture, a sound, a song or a file in the game’s own format here, for your C code to load.' : undefined} />
  </section>
</div>
{#if adding}
  <AddedDialog title="Add a file to the game" action="Add" pick name={folder.startsWith('added/') ? folder.slice(6) + '/' : ''} onsave={add} onclose={() => adding = false} />
{/if}

<style>
  .files { flex: 1; display: flex; min-height: 0; }
  .list { flex: 1; min-width: 0; display: flex; flex-direction: column; padding: 12px 16px; min-height: 0; }
  .toolbar { display: flex; gap: 10px; align-items: center; flex-wrap: wrap; margin-bottom: 10px; }
  .problem { margin: 0 0 10px; }
  .find { width: 320px; }
</style>
