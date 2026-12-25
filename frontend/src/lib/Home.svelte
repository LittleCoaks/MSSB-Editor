<script lang="ts">
  // The front page: the places in the game as tiles, and one-click links to every character and stadium.
  import { app } from './state.svelte'
  import { to } from './router.svelte'
  import Thumb from './Thumb.svelte'
  import { characterShot, stadiumShot, type Shot } from './thumb3d'
  import { PLACES, hasPictures, isObject, isUnused } from './places'
  import type { EntrySummary } from './api'

  const first = (test: (e: EntrySummary) => boolean) => {
    for (const e of app.entries.values()) if (test(e)) return e
    return null
  }
  // one picture per place that has something to show, a sign for the others
  const mario = $derived(app.roster.find(c => c.name === 'Mario') ?? app.roster[0])
  const object = $derived(first(e => isObject(e) && !isUnused(e) && e.path === 'prop/mushroom_cup.dat') ?? first(e => isObject(e) && !isUnused(e)))
  const picture = $derived(first(e => e.path.startsWith('tex/captain_artwork') && hasPictures(e)) ?? first(e => e.kind === 'textures' && !isUnused(e) && hasPictures(e)))
  const pics: Record<string, { model?: Shot; tex?: number | null } | undefined> = $derived({
    characters: mario && { model: characterShot(mario), tex: mario.thumb },
    stadiums: app.stadiums[0] && { model: stadiumShot(app.stadiums[0]), tex: app.stadiums[0].thumb },
    objects: object ? { model: { entry: object.id } } : undefined,
    pictures: picture ? { tex: picture.id } : undefined,
  })
  const SIGNS: Record<string, string> = { music: '\u266b', sounds: '\u{1f50a}\ufe0e', text: 'Aa', movies: '\u25b6\ufe0e', values: '1.5' }
</script>

<div class="page">
  <h1>What are you looking for?</h1>
  {#if app.changes > 0}
    <p class="line"><a href={to('changes')}>{app.changes} {app.changes === 1 ? 'change' : 'changes'} to review</a></p>
  {/if}
  {#if !app.canEdit}
    <p class="line dim small">{app.game?.writable ? 'Only music can be changed so far.' : 'This game is view only.'} <a href={to('settings')}>Prepare it for editing</a></p>
  {/if}

  <div class="tiles">
    {#each PLACES as p (p.page)}
      <a class="tile" href={to(p.page)}>
        <span class="pic checker">{#if pics[p.page]}<Thumb {...pics[p.page]} />{:else}<span class="sign">{SIGNS[p.page] ?? ''}</span>{/if}</span>
        <span class="nm">{p.label}</span>
        <span class="dim small about">{p.about}</span>
      </a>
    {/each}
  </div>

  <section class="block">
    <h3>Characters</h3>
    <div class="quick">
      {#each app.roster as c (c.id)}
        <a class="qlink" href={to('characters', c.id)}>
          <Thumb model={characterShot(c)} tex={c.thumb} /><span>{c.name}</span>
        </a>
      {/each}
    </div>
  </section>

  <section class="block">
    <h3>Stadiums</h3>
    <div class="quick">
      {#each app.stadiums as s (s.id)}
        <a class="qlink" href={to('stadiums', s.id)}>
          <Thumb model={stadiumShot(s)} tex={s.thumb} /><span>{s.name}</span>
        </a>
      {/each}
    </div>
  </section>
</div>

<style>
  .sign { font-size: 34px; color: var(--dim); }
  .line { margin: 0 0 12px; }
  .about { margin-top: 2px; }
  .quick { display: flex; flex-wrap: wrap; gap: 6px; }
  .qlink { display: inline-flex; align-items: center; gap: 6px; padding: 2px 10px 2px 2px; border: 1px solid var(--line); border-radius: 16px; color: var(--fg); background: var(--panel); }
  .qlink:hover { border-color: var(--acc); text-decoration: none; }
  .qlink :global(img) { width: 28px; height: 28px; border-radius: 50%; object-fit: cover; background: #0f1115; }
</style>
