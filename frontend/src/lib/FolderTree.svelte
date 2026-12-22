<script module lang="ts">
  // Files that have no folder are listed under this name.
  export const NO_FOLDER = '(no folder)'
  // The folder a file's path sits in: "aram/char" for "aram/char/mario.dat".
  export function folderOf(path: string): string {
    const i = path.lastIndexOf('/')
    return i <= 0 ? NO_FOLDER : path.slice(0, i)
  }
</script>

<script lang="ts">
  import { untrack } from 'svelte'
  // The files as a folder tree, laid out the way the game's source names them: char/mario, stadium/..., snd/...
  // Picking a folder narrows the file list to what is under it.
  type Node = { name: string; path: string; count: number; children: Map<string, Node> }

  let { paths, selected = '', onselect }: { paths: string[]; selected?: string; onselect: (folder: string) => void } = $props()

  let open = $state<Set<string>>(new Set())

  const root = $derived.by(() => {
    const r: Node = { name: '', path: '', count: 0, children: new Map() }
    for (const p of paths) {
      const parts = folderOf(p).split('/')
      let n = r
      n.count++
      for (let i = 0; i < parts.length; i++) {
        let c = n.children.get(parts[i])
        if (!c) {
          c = { name: parts[i], path: parts.slice(0, i + 1).join('/'), count: 0, children: new Map() }
          n.children.set(parts[i], c)
        }
        c.count++
        n = c
      }
    }
    return r
  })

  type Row = { node: Node; depth: number }
  const rows = $derived.by(() => {
    const out: Row[] = []
    const walk = (n: Node, depth: number) => {
      // the folder with no name goes last
      const kids = [...n.children.values()].sort((a, b) => (a.name === NO_FOLDER ? 1 : b.name === NO_FOLDER ? -1 : a.name.localeCompare(b.name)))
      for (const c of kids) {
        out.push({ node: c, depth })
        if (open.has(c.path)) walk(c, depth + 1)
      }
    }
    walk(root, 0)
    return out
  })

  // a selected folder is shown open, with its parents
  $effect(() => {
    if (!selected) return
    const parts = selected.split('/')
    const want = parts.map((_, i) => parts.slice(0, i + 1).join('/'))
    untrack(() => { if (want.some(p => !open.has(p))) open = new Set([...open, ...want]) })
  })

  function toggle(path: string, ev: MouseEvent) {
    ev.stopPropagation()
    const s = new Set(open)
    s.has(path) ? s.delete(path) : s.add(path)
    open = s
  }
</script>

<nav class="tree">
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="item" class:on={selected === ''} onclick={() => onselect('')}>
    <span class="twisty"></span><span class="label">All files</span><span class="count">{root.count}</span>
  </div>
  {#each rows as { node, depth } (node.path)}
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
    <div class="item" class:on={selected === node.path} style="padding-left:{8 + depth * 14}px"
         onclick={() => onselect(node.path)} title={node.path}>
      <span class="twisty" onclick={e => toggle(node.path, e)}>{node.children.size ? (open.has(node.path) ? '▾' : '▸') : ''}</span>
      <span class="label">{node.name}</span><span class="count">{node.count}</span>
    </div>
  {/each}
</nav>

<style>
  .tree { width: 220px; flex: 0 0 220px; overflow: auto; border-right: 1px solid var(--line); padding: 8px 0; font-size: 13px; }
  .item { display: flex; align-items: center; gap: 4px; padding: 2px 8px; cursor: pointer; white-space: nowrap; }
  .item:hover { background: var(--panel2); }
  .item.on { background: var(--panel2); outline: 1px solid var(--acc); }
  .twisty { width: 12px; flex: 0 0 12px; color: var(--dim); text-align: center; }
  .label { overflow: hidden; text-overflow: ellipsis; }
  .count { margin-left: auto; color: var(--dim); font-size: 11px; padding-left: 6px; }
</style>
