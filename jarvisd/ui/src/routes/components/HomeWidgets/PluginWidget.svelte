<script>
  import { onMount } from "svelte";
  import { api, icon, toast } from "#helpers/core.js";
  import PluginBlocks from "./PluginBlocks.svelte";

  let { pluginId, widgetId, title = "Виджет", refreshS = 60 } = $props();
  let view = $state.raw(null);
  let loading = $state(false);
  let error = $state("");
  let busy = $state("");

  async function load(fresh = false) {
    if (loading) return;
    loading = true;
    try {
      const next = await api(
        "GET",
        `/api/panel/widgets/plugin/${encodeURIComponent(pluginId)}/${encodeURIComponent(widgetId)}${fresh ? "?fresh=true" : ""}`,
      );
      view = next;
      error = "";
    } catch (e) {
      error = e.message;
    } finally {
      loading = false;
    }
  }

  async function trigger(action, payload = null) {
    busy = action;
    try {
      const res = await api(
        "POST",
        `/api/panel/widgets/plugin/${encodeURIComponent(pluginId)}/${encodeURIComponent(widgetId)}/action`,
        { action, payload },
      );
      if (res.message) toast(res.message);
      if (res.view) view = res.view;
      else await load(true);
    } catch (e) {
      toast(e.message, true);
    } finally {
      busy = "";
    }
  }

  onMount(() => {
    void load(false);
    const ms = Math.max(15, Number(refreshS) || 60) * 1000;
    const id = setInterval(() => { if (!document.hidden && !busy) void load(false); }, ms);
    return () => clearInterval(id);
  });
</script>

<section class="card hw-w pw-card" aria-label={view?.title || title}>
  <div class="card-head">
    <div class="pw-head">
      <h2 title={view?.title || title}>{@html icon("puzzle")}<span class="hw-tl">{view?.title || title}</span></h2>
      {#if view?.subtitle}<small>{view.subtitle}</small>{/if}
    </div>
    <div class="pw-head-r">
      {#if view?.badge}<span class={["badge", view.accent]}>{view.badge}</span>{/if}
      <button type="button" class="ib hw-refresh" disabled={loading} onclick={() => load(true)} aria-label="Обновить виджет">
        {@html icon("refresh")}
      </button>
    </div>
  </div>

  {#if !view && !error}
    <p class="muted">Загружаю виджет…</p>
  {:else if error && !view}
    <p class="err">{error}</p>
  {:else if view?.blocks?.length}
    <PluginBlocks blocks={view.blocks} {busy} onaction={trigger} />
  {:else}
    <p class="muted">Нет данных от плагина.</p>
  {/if}
</section>

<style>
  .pw-card { container-type: size; }
  .pw-head { display: grid; gap: 1px; flex: 1; min-width: 0; }
  .pw-head small { font-size: 12px; line-height: 1.3; color: var(--fg2); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .pw-head-r { display: flex; align-items: center; gap: 6px; flex: 0 1 auto; min-width: 0; }
  .pw-head-r .badge { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; min-width: 0; }
  @container (max-width: 210px) {
    .pw-head small { display: none; }
  }
  @container (max-height: 160px) {
    .pw-head small { display: none; }
  }
</style>
