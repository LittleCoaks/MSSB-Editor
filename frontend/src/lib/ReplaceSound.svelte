<script lang="ts">
  // The form that replaces one sound sample with a sound file. Used on the sounds
  // page and on a character's voice.
  import { api } from './api'

  let { entry, sample, stereo, rate, name, oncancel, ondone }: {
    entry: number; sample: number; stereo: boolean; rate: number; name: string
    oncancel: () => void; ondone: (text: string) => Promise<void>
  } = $props()

  let file = $state<File | null>(null)
  let loop = $state<'auto' | 'on' | 'off'>('auto')
  let rateChoice = $state('')
  let busy = $state(false)
  let err = $state('')

  async function replace() {
    if (!file) return
    const fd = new FormData()
    fd.append('file', file); fd.append('loop', loop); fd.append('rate', rateChoice); fd.append('stereo', stereo ? '1' : '0')
    busy = true; err = ''
    try {
      const r = await api.replaceSound(entry, sample, fd)
      const groups = r.files > 1 ? ` in ${r.files} sound groups` : ''
      await ondone(r.files ? `Replaced ${name}${groups}` : 'Nothing changed')
    } catch (e: any) { err = e.message } finally { busy = false }
  }
</script>

<div class="replace">
  <div class="row">
    <label class="btn">{file ? file.name : 'Choose a sound file…'} <input type="file" accept="audio/*,.wav,.mp3,.flac,.ogg,.m4a,.aac,.aiff,.aif,.opus,.wma" hidden onchange={e => (file = (e.target as HTMLInputElement).files?.[0] ?? null)}></label>
    <label>Loop <select bind:value={loop}><option value="auto">as the original</option><option value="on">loop</option><option value="off">play once</option></select></label>
    <label>Rate <select bind:value={rateChoice}><option value="">as the original ({rate} Hz)</option>{#each [48000, 44100, 32000, 22050, 16000] as x}<option value={String(x)}>{x} Hz</option>{/each}</select></label>
    <button class="primary" disabled={busy || !file} onclick={replace}>{busy ? 'Replacing…' : `Replace ${name}`}</button>
    <button disabled={busy} onclick={oncancel}>Cancel</button>
  </div>
  <div class="dim small">{stereo ? 'The left and right channels go into the two samples.' : 'A stereo file is mixed to mono.'} Loop points saved in a WAV are used; otherwise a looping sound repeats from its start. A lower rate takes less of the game's audio memory.</div>
  {#if err}<div class="warn small">{err}</div>{/if}
</div>

<style>
  .replace { margin: 6px 0; }
  .replace .row { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; margin: 6px 0; }
  .small { font-size: 12px; }
</style>
