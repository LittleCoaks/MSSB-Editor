<script lang="ts">
  // Stops a running job, such as an extraction, a build or a movie export.
  import { api, type Job } from './api'
  let { job }: { job: Job } = $props()
  let asked = $state('')   // the job that was asked to stop
  let failed = $state('')
  async function stop() {
    asked = job.id; failed = ''
    try { await api.cancelJob(job.id) } catch (e: any) { asked = ''; failed = e.message }
  }
</script>

{#if job.state === 'running'}
  <button class="small" disabled={asked === job.id} onclick={stop}>{asked === job.id ? 'Stopping…' : 'Stop'}</button>
  {#if failed}<span class="warn">{failed}</span>{/if}
{/if}
