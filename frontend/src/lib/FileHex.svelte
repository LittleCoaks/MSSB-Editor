<script lang="ts">
  import { api, kb, hex } from './api'

  // Mounted only when the Hex view is opened, so the bytes load on demand.
  let { id, size }: { id: number; size: number } = $props()
  const PAGE = 4096

  let at = $state(0)
  let text = $state('')
  let err = $state('')

  async function load(off: number) {
    at = Math.max(0, off)
    try {
      const r = await api.hex(id, at, PAGE)
      const b = r.hex.match(/../g) ?? []
      let out = ''
      for (let i = 0; i < b.length; i += 16) {
        const row = b.slice(i, i + 16)
        out += (r.offset + i).toString(16).padStart(8, '0') + '  ' + row.join(' ').padEnd(47) + '  '
          + row.map(x => { const c = parseInt(x, 16); return c >= 32 && c < 127 ? String.fromCharCode(c) : '.' }).join('') + '\n'
      }
      text = out || '(end of file)'
      err = ''
    } catch (e: any) { err = e.message }
  }
  load(0)
</script>

<div class="row" style="margin-bottom:8px">
  <button onclick={() => load(at - PAGE)} disabled={at === 0}>◀</button>
  <input type="text" value={hex(at)} onkeydown={e => { if (e.key === 'Enter') load(parseInt((e.target as HTMLInputElement).value, 16) || 0) }} style="width:120px">
  <button onclick={() => load(at + PAGE)}>▶</button>
  <span class="dim">of {kb(size)}</span>
</div>
{#if err}<div class="warn small">{err}</div>{/if}
<pre>{text}</pre>
