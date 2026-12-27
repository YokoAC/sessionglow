<script lang="ts">
  import { call, message } from '../api'
  import { app } from '../store.svelte'
  import type { Project } from '../types'

  /** `choices`: the ticked lamps of all systems. */
  let { choices }: { choices: { key: string; id: string; name: string; system: string }[] } = $props()

  const agg = $derived(app.snap!.aggregation)
  let error = $state('')

  function save() {
    // A row without a folder is still being filled in: it waits here, the rest is saved.
    const { mode, projects } = $state.snapshot(agg)
    call('set_aggregation', { aggregation: { mode, projects: projects.filter((p) => p.path) } }).then(() => (error = ''), (e) => (error = message(e)))
  }

  async function browse(project: Project) {
    const folder = await call<string | null>('pick_folder')
    if (!folder) return
    project.path = folder
    save()
  }

  function assign(project: Project, id: string, on: boolean) {
    for (const p of agg.projects) p.lights = p.lights.filter((l) => l !== id) // one project per lamp
    if (on) project.lights.push(id)
    save()
  }
</script>

<section class="card stack">
  <h2 class="label">Projects</h2>
  <div class="option">
    <input
      id="per-project"
      type="checkbox"
      checked={agg.mode === 'per-project'}
      onchange={(e) => ((agg.mode = e.currentTarget.checked ? 'per-project' : 'priority'), save())}
    />
    <label for="per-project">Give a project its own lamps</label>
  </div>
  {#if agg.mode === 'per-project'}
    {#each agg.projects as project, i (i)}
      <div class="project stack">
        <div class="line">
          <label class="small muted" for="path-{i}">Project folder</label>
          <input
            id="path-{i}"
            type="text"
            class="grow"
            placeholder="C:\Development\my-project"
            value={project.path}
            onchange={(e) => ((project.path = e.currentTarget.value.trim()), save())}
          />
          <button class="btn" onclick={() => browse(project)}>Browse</button>
          <button class="btn" aria-label="Remove project {project.path}" onclick={() => (agg.projects.splice(i, 1), save())}>
            Remove
          </button>
        </div>
        {#if !project.path}
          <span class="small muted">Not saved yet: choose a folder.</span>
        {/if}
        <div class="line">
          {#each choices as lamp (lamp.key)}
            <span class="option">
              <input
                id="p{i}-{lamp.key}"
                type="checkbox"
                checked={project.lights.includes(lamp.id)}
                onchange={(e) => assign(project, lamp.id, e.currentTarget.checked)}
              />
              <label for="p{i}-{lamp.key}">{lamp.name} <span class="small muted">{lamp.system}</span></label>
            </span>
          {:else}
            <span class="small muted">Tick lamps in the list above first.</span>
          {/each}
        </div>
      </div>
    {/each}
    <div>
      <button class="btn" onclick={() => agg.projects.push({ path: '', lights: [] })}>Add project</button>
    </div>
    <p class="small muted">
      Sessions in a project folder, or below it, drive only that project's lamps. Ticked lamps without a project keep
      showing the most urgent state of all sessions.
    </p>
  {/if}
  {#if error}<p class="note bad" role="alert">{error}</p>{/if}
</section>

<style>
  .project {
    padding-top: 12px;
    border-top: 1px solid var(--line);
  }

  .project .option {
    margin-left: 0;
    padding-right: 12px;
  }
</style>
