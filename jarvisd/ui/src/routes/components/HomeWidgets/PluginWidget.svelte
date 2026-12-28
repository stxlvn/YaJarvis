<script>
  import { onMount } from "svelte";
  import { api, icon, toast } from "#helpers/core.js";

  let { pluginId, widgetId, title = "Виджет", refreshS = 60 } = $props();
  let view = $state.raw(null);
  let loading = $state(true);
  let error = $state("");
  let busy = $state("");

  async function load(fresh = false) {
    loading = true;
    error = "";
    try {
      view = await api(
        "GET",
        `/api/panel/widgets/plugin/${encodeURIComponent(pluginId)}/${encodeURIComponent(widgetId)}${fresh ? "?fresh=1" : ""}`,
      );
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

<section class="card pw-card" aria-label={view?.title || title}>
  <div class="card-head">
    <div class="pw-head">
      <h2>{@html icon("puzzle")} {view?.title || title}</h2>
      {#if view?.subtitle}<small>{view.subtitle}</small>{/if}
    </div>
    <div class="pw-head-r">
      {#if view?.badge}<span class={["badge", view.accent]}>{view.badge}</span>{/if}
      <button type="button" class="ib" disabled={loading} onclick={() => load(true)} aria-label="Обновить виджет">
        {@html icon("refresh")}
      </button>
    </div>
  </div>

  {#if loading && !view}
    <p class="muted">Загружаю виджет…</p>
  {:else if error}
    <p class="err">{error}</p>
  {:else if view?.blocks?.length}
    <div class="pw-blocks">
      {#each view.blocks as b, idx (idx)}
        {#if b.type === "stat"}
          <div class={["pw-stat", b.tone]}>
            <b>{b.value}</b>
            {#if b.label}<span>{b.label}</span>{/if}
            {#if b.hint}<small>{b.hint}</small>{/if}
          </div>
        {:else if b.type === "list"}
          <div class="pw-list">
            {#each b.items as it, j (j)}
              <div class="pw-row">
                <span>{it.label}{#if it.hint}<small>{it.hint}</small>{/if}</span>
                {#if it.value}<b class={it.tone}>{it.value}</b>{/if}
              </div>
            {/each}
          </div>
        {:else if b.type === "progress"}
          <div class="pw-prog">
            <div class="pw-prog-h"><span>{b.label}</span><small>{b.hint || `${Math.round((b.value / b.max) * 100)}%`}</small></div>
            <progress class="bar" value={b.value} max={b.max}></progress>
          </div>
        {:else if b.type === "toggle"}
          <label class="sw pw-sw">
            <span>{b.label}{#if b.hint}<small>{b.hint}</small>{/if}</span>
            <input type="checkbox" role="switch" checked={b.checked} disabled={busy === b.action}
              onchange={() => trigger(b.action, { checked: !b.checked })}>
            <span class="tr"></span>
          </label>
        {:else if b.type === "actions"}
          <div class="row">
            {#each b.items as actItem, j (j)}
              <button
                type="button"
                class={["btn sm", actItem.primary && "primary", actItem.danger && "ghost danger"]}
                disabled={busy === actItem.action}
                onclick={() => trigger(actItem.action, actItem.payload)}
              >{actItem.label}</button>
            {/each}
          </div>
        {:else if b.type === "text"}
          <p class:muted={b.muted} class="pw-text">{b.text}</p>
        {/if}
      {/each}
    </div>
  {:else}
    <p class="muted">Нет данных от плагина.</p>
  {/if}
</section>

<style>
  .pw-card { container-type: size; display: flex; flex-direction: column; gap: 10px; height: 100%; min-height: 0; overflow: hidden; }
  .pw-card > .card-head { margin-bottom: 0; flex: none; flex-wrap: nowrap; gap: 6px; }
  .pw-head { display: grid; gap: 2px; min-width: 0; }
  .pw-head h2 { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .pw-head small { font-size: 12px; color: var(--fg2); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .pw-head-r { display: flex; align-items: center; gap: 4px; flex: none; }
  .pw-blocks { display: flex; flex-direction: column; justify-content: flex-start; gap: 10px; flex: 1; min-height: 0; overflow-y: auto; scrollbar-width: none; }
  .pw-blocks::-webkit-scrollbar { display: none; }
  .pw-stat { display: grid; gap: 2px; }
  .pw-stat b { font-size: clamp(24px, min(11cqi, 15cqh), 48px); line-height: 1.08; font-weight: 800; }
  .pw-stat.ok b { color: var(--ok); }
  .pw-stat.warn b { color: var(--warn); }
  .pw-stat.bad b { color: var(--bad); }
  .pw-stat.acc b { color: var(--acc); }
  .pw-stat span { font-size: 13.5px; font-weight: 600; }
  .pw-stat small { font-size: 12px; color: var(--fg2); }
  .pw-list { display: grid; gap: 4px; }
  .pw-row { display: flex; justify-content: space-between; align-items: baseline; gap: 10px; padding: 6px 0; border-bottom: 1px solid var(--soft-line); font-size: 13px; }
  .pw-row:last-child { border-bottom: 0; }
  .pw-row small { display: block; font-size: 11.5px; color: var(--fg2); }
  .pw-row b { white-space: nowrap; flex: none; }
  .pw-row b.ok { color: var(--ok); }
  .pw-row b.warn { color: var(--warn); }
  .pw-row b.bad { color: var(--bad); }
  .pw-prog { display: grid; gap: 4px; }
  .pw-prog-h { display: flex; justify-content: space-between; gap: 8px; font-size: 12.5px; }
  .pw-prog-h small { color: var(--fg2); white-space: nowrap; }
  .pw-prog progress.bar { width: 100%; height: 7px; }
  .pw-sw { display: flex; justify-content: space-between; align-items: center; gap: 12px; width: 100%; font-size: 13.5px; }
  .pw-sw small { display: block; font-size: 11.5px; color: var(--fg2); }
  .pw-text { margin: 0; font-size: 13px; line-height: 1.5; }

  @container (max-height: 155px) {
    .pw-card { gap: 5px; padding: 10px 12px; }
    .pw-head small { display: none; }
    .pw-blocks { gap: 5px; overflow: hidden; }
    .pw-stat { display: flex; align-items: baseline; flex-wrap: nowrap; gap: 6px; min-width: 0; }
    .pw-stat b { font-size: 21px; flex: none; }
    .pw-stat span { font-size: 12px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
    .pw-stat small { display: none; }
    .pw-prog { gap: 3px; }
    .pw-prog-h { font-size: 11.5px; }
    .pw-row { padding: 3px 0; font-size: 12px; }
  }
  @container (max-height: 120px) {
    .pw-list { display: none; }
  }
  @container (min-height: 360px) {
    .pw-blocks { justify-content: space-between; gap: 12px; }
    .pw-stat { padding: 12px 14px; border-radius: 12px; background: var(--raise); border: 1px solid var(--soft-line); }
    .pw-prog { padding: 11px 14px; border-radius: 12px; background: var(--raise); border: 1px solid var(--soft-line); gap: 7px; }
    .pw-list { gap: 8px; }
    .pw-row { padding: 10px 12px; border-bottom: 0; border-radius: 11px; background: var(--raise); border: 1px solid var(--soft-line); }
  }
</style>
