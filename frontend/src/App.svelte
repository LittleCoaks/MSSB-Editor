<script lang="ts">
  import { onMount } from 'svelte'
  import { app } from './lib/state.svelte'
  import { router, to, type PageId } from './lib/router.svelte'
  import { PLACES, kindOf } from './lib/places'
  import Search from './lib/Search.svelte'
  import PlayBar from './lib/PlayBar.svelte'
  import UndoBar from './lib/UndoBar.svelte'
  import Home from './lib/Home.svelte'
  import Characters from './lib/Characters.svelte'
  import Stadiums from './lib/Stadiums.svelte'
  import Objects from './lib/Objects.svelte'
  import Pictures from './lib/Pictures.svelte'
  import Music from './lib/Music.svelte'
  import Sounds from './lib/Sounds.svelte'
  import TextPage from './lib/TextPage.svelte'
  import Movies from './lib/Movies.svelte'
  import Values from './lib/Values.svelte'
  import Files from './lib/Files.svelte'
  import FilePage from './lib/FilePage.svelte'
  import Changes from './lib/Changes.svelte'
  import GameSetup from './lib/GameSetup.svelte'
  import UnsavedDialog from './lib/UnsavedDialog.svelte'
  import { CLOSE, mayGo, saveAll, unsavedCount, ask } from './lib/unsaved.svelte'

  // tells the window whether closing needs a question (the native side reads this flag)
  const tell = (on: boolean) => fetch('/api/native/unsaved?on=' + (on ? '1' : '0'), { method: 'POST' }).catch(() => { /* the window just closes */ })
  const edits = $derived(unsavedCount() > 0)
  $effect(() => { tell(edits) })

  onMount(() => {
    app.refresh(); app.checkUpdates()
    // the browser's own question, for a closed tab or a reload
    const leaving = (e: BeforeUnloadEvent) => { if (unsavedCount() > 0) { e.preventDefault(); e.returnValue = '' } }
    // the desktop window asks before it closes, and the page answers here
    const closing = async () => {
      tell(edits)   // so the window knows the page heard it
      if (await mayGo(CLOSE)) await fetch('/api/native/close', { method: 'POST' }).catch(() => { /* the window stays open */ })
    }
    window.addEventListener('beforeunload', leaving)
    window.addEventListener('mssb-close', closing)
    return () => { window.removeEventListener('beforeunload', leaving); window.removeEventListener('mssb-close', closing) }
  })

  // Ctrl+S saves every page's edits
  function saveKey(e: KeyboardEvent) {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 's' && !ask.open) {
      e.preventDefault()
      saveAll()
    }
  }

  const ok = $derived(!!app.game?.ok)
  // a file belongs under its character, its stadium or Text in the sidebar, else under All files
  const section = $derived.by((): PageId => {
    if (router.page !== 'file') return router.page
    const e = app.entries.get(+router.id)
    const owner = e && app.ownerOf(e)
    return owner ? (owner.href.split('/')[1] as PageId) : e && kindOf(e) === 'text' ? 'text' : 'files'
  })
  // a new game, or another release of the decomp folder: no page keeps the old one's data
  const gameKey = $derived((app.game?.setting ?? '') + '|' + (app.game?.release ?? ''))
  const source = $derived(!app.game ? '' : app.game.project ? 'Decomp folder' : app.game.layout === 'iso' ? 'Disc image' : 'Extracted disc')
</script>

<svelte:window onkeydown={saveKey} />
<UnsavedDialog />

<header>
  <button class="nav" onclick={() => history.back()} title="Back (Alt+Left)" aria-label="Back">←</button>
  <button class="nav" onclick={() => history.forward()} title="Forward (Alt+Right)" aria-label="Forward">→</button>
  <Search />
  <div class="status">
    {#if ok}<UndoBar />{/if}
    {#if app.changes}<a class="pill rw" href={to('changes')}>{app.changes} changed</a>{/if}
    {#if ok}<PlayBar />{/if}
  </div>
</header>

{#if app.update?.status?.available && !app.updateDismissed}
  <div class="banner">
    <span>Version {app.update.status.latest} is available.</span>
    <a href={to('settings')}>See the update</a>
    <button class="link" onclick={() => (app.updateDismissed = true)}>Not now</button>
  </div>
{/if}

<div class="body">
  <nav aria-label="Sections">
    <a class="brand" href={to('home')} class:on={section === 'home'}>MSSB Editor</a>
    {#each PLACES as p}<a href={to(p.page)} class:on={section === p.page} class:off={!ok} aria-current={section === p.page ? 'page' : undefined}>{p.label}</a>{/each}
    <hr>
    <a href={to('files')} class:on={section === 'files'} class:off={!ok}>All files</a>
    <span class="grow"></span>
    <a class="game" href={to('settings')} class:on={section === 'settings'} title={app.game?.setting ?? ''}>
      <span>Game and settings</span>
      <span class="dim small">{#if app.loading}Opening…{:else if ok}{source}{app.game?.version ? ' · ' + app.game.version : ''}{app.canEdit ? '' : app.game?.writable ? ' · music only' : ' · view only'}{:else}No game open{/if}</span>
    </a>
  </nav>
  <main>
    {#if app.error}<div class="card warn" style="margin:16px">{app.error}</div>{/if}
    {#if router.page === 'settings' || (!ok && !app.loading)}
      <GameSetup />
    {:else if !ok}
      <p class="dim" style="padding:24px">Opening the game…</p>
    {:else}
    {#key gameKey}
    {#if router.page === 'characters'}<Characters />
    {:else if router.page === 'stadiums'}<Stadiums />
    {:else if router.page === 'objects'}<Objects />
    {:else if router.page === 'pictures'}<Pictures />
    {:else if router.page === 'music'}<Music />
    {:else if router.page === 'sounds'}<Sounds />
    {:else if router.page === 'text'}<TextPage />
    {:else if router.page === 'movies'}<Movies />
    {:else if router.page === 'values'}<Values />
    {:else if router.page === 'files'}<Files />
    {:else if router.page === 'file'}{#key router.id}<FilePage id={+router.id} />{/key}
    {:else if router.page === 'changes'}<Changes />
    {:else}<Home />{/if}
    {/key}
    {/if}
  </main>
</div>

<style>
  header { display: flex; align-items: center; gap: 8px; padding: 8px 12px; background: var(--panel); border-bottom: 1px solid var(--line); }
  .nav { background: none; border-color: transparent; padding: 6px 10px; }
  .status { display: flex; align-items: center; gap: 8px; margin-left: auto; }
  .banner { display: flex; gap: 14px; align-items: center; padding: 7px 16px; background: var(--sel); }
  .link { background: none; border: none; color: var(--dim); padding: 0; }
  .body { flex: 1; display: flex; min-height: 0; }
  nav { width: 188px; flex: none; display: flex; flex-direction: column; gap: 1px; padding: 10px 8px; background: var(--panel); border-right: 1px solid var(--line); overflow: auto; }
  nav a { color: var(--fg); padding: 6px 10px; border-radius: 6px; }
  nav a:hover { background: var(--panel2); text-decoration: none; }
  nav a.on { background: var(--sel); }
  nav a.off { color: var(--dim); pointer-events: none; }
  nav .brand { font-weight: 600; margin-bottom: 6px; }
  nav hr { width: calc(100% - 20px); border: none; border-top: 1px solid var(--line); margin: 8px 10px; }
  .grow { flex: 1; }
  .game { display: flex; flex-direction: column; line-height: 1.3; }
  main { flex: 1; min-width: 0; min-height: 0; overflow: auto; display: flex; flex-direction: column; }
  @media (max-width: 860px) { nav { width: 150px; } }
</style>
