<script module>
  let recentPoints = [];
  const historyInterval = 15000;
</script>

<script>
  import { onMount, untrack } from "svelte";
  import { api, icon } from "#helpers/core.js";
  import { S } from "#state/panelState.js";
  import { readMetrics } from "./metrics.js";
  import { fitTiles, moveTile, placeTiles, readTiles, resizeTile } from "./tiles.js";
  import MetricCard from "./MetricCard/MetricCard.svelte";

  // grid — блок стоит в сетке виджетов: набор и размер плиток свои, есть плитки плагинов.
  let { grid = false, tiles = undefined, plugins = [], editing = false, onchange } = $props();

  const controller = new AbortController();
  const { signal } = controller;
  let system = $state.raw(S.sys);
  let points = $state.raw(recentPoints);
  let cards = $derived(readMetrics(system, points));
  let lastRequest = 0;
  let pending = false;

  onMount(() => {
    void loadHistory();
    return () => controller.abort();
  });

  export function refresh() {
    system = S.sys;
    if (Date.now() - lastRequest > historyInterval) void loadHistory();
    loadPluginTiles();
  }

  async function loadHistory() {
    if (pending || signal.aborted) return;
    pending = true;
    lastRequest = Date.now();
    try {
      const data = await api("GET", "/api/stats?range=900", undefined, { signal });
      points = recentPoints = data.points || [];
    } catch {
      // При ошибке показываем последнюю полученную историю.
    } finally {
      pending = false;
    }
  }

  let width = $state(0);
  let height = $state(0);
  let resizing = $state.raw(null);
  let moving = $state.raw(null); // { id, over }
  let views = $state.raw({});
  const asked = new Map();

  let list = $derived(readTiles(tiles));
  // Пока плитку тянут за угол, число колонок не меняется: иначе она прыгала бы под курсором.
  let plan = $derived(resizing ? placeTiles(list, resizing.cols) : fitTiles(list, width, height));

  function cardOf(id) {
    const own = cards.find((card) => card.id === id);
    if (own) return own;
    const meta = plugins.find((metric) => metric.id === id);
    return { value: null, series: [], ...views[id], id, label: meta?.title || id.split(":").at(-1) };
  }

  $effect(() => {
    void list;
    void plugins;
    untrack(loadPluginTiles);
  });

  function loadPluginTiles() {
    if (!grid) return;
    for (const { id } of list) {
      if (!id.startsWith("plugin:")) continue;
      const wait = Math.max(15, plugins.find((metric) => metric.id === id)?.refresh_s || 60) * 1000;
      if (Date.now() - (asked.get(id) || 0) < wait) continue;
      asked.set(id, Date.now());
      void loadPluginTile(id);
    }
  }

  async function loadPluginTile(id) {
    const [, plugin, metric] = id.split(":").map(encodeURIComponent);
    let view;
    try {
      view = await api("GET", `/api/panel/metrics/plugin/${plugin}/${metric}`, undefined, { signal });
    } catch (e) {
      if (signal.aborted) return;
      view = { error: e.message };
    }
    views = { ...views, [id]: view };
  }

  function change(next) {
    if (next !== list) onchange?.(next);
  }

  function take(event) {
    if (event.pointerType === "mouse" && event.button !== 0) return false;
    event.preventDefault();
    event.stopPropagation();
    try { event.currentTarget.setPointerCapture(event.pointerId); } catch { /* ignore */ }
    return true;
  }

  function startMove(event, id) {
    if (take(event)) moving = { id, over: id };
  }

  function onMove(event) {
    if (!moving) return;
    const tile = [...event.currentTarget.closest(".metric-tiles").children].find((node) => {
      const box = node.getBoundingClientRect();
      return event.clientX >= box.left && event.clientX <= box.right && event.clientY >= box.top && event.clientY <= box.bottom;
    });
    const over = tile?.dataset.tile;
    if (over && over !== moving.over) moving = { ...moving, over };
  }

  function endMove() {
    if (!moving) return;
    const { id, over } = moving;
    moving = null;
    change(moveTile(list, id, over));
  }

  function startResize(event, cell) {
    if (!take(event)) return;
    const box = event.currentTarget.closest(".metric-tile").getBoundingClientRect();
    resizing = {
      ...cell, cols: plan.cols, before: list, x: event.clientX, y: event.clientY,
      stepX: box.width / cell.w, stepY: box.height / cell.h,
    };
  }

  function onResize(event) {
    if (!resizing) return;
    const { id, w, h, cols, x, y, stepX, stepY } = resizing;
    change(resizeTile(list, id, Math.min(cols, w + Math.round((event.clientX - x) / stepX)), h + Math.round((event.clientY - y) / stepY)));
  }

  /** Стрелки на ручках: то же самое без мыши. */
  function onMoveKey(event, id) {
    const step = { ArrowLeft: -1, ArrowUp: -1, ArrowRight: 1, ArrowDown: 1 }[event.key];
    if (!step) return;
    event.preventDefault();
    change(moveTile(list, id, list[list.findIndex((tile) => tile.id === id) + step]?.id));
  }

  function onResizeKey(event, cell) {
    const [dw, dh] = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[event.key] || [];
    if (dw === undefined) return;
    event.preventDefault();
    change(resizeTile(list, cell.id, cell.w + dw, cell.h + dh));
  }

  // Esc сначала бросает начатое движение плитки и только потом закрывает редактор.
  function onEscape(event) {
    if (event.key !== "Escape" || !moving && !resizing) return;
    event.preventDefault();
    event.stopPropagation();
    if (resizing) change(resizing.before);
    moving = resizing = null;
  }
</script>

<svelte:window onkeydowncapture={onEscape} />

{#if !grid}
  <div class="kpis stagger" id="kpis">
    {#each cards as card (card.id)}
      <MetricCard metric={card} />
    {/each}
  </div>
{:else if list.length}
  <div class="metric-tiles" id="kpis" style:--cols={plan.cols} style:--rows={plan.rows} bind:clientWidth={width} bind:clientHeight={height}>
    {#each plan.cells as cell (cell.id)}
      {@const card = cardOf(cell.id)}
      <div
        class={["metric-tile", moving?.id === cell.id && "is-moving", moving && moving.id !== cell.id && moving.over === cell.id && "is-target",
          cell.col + cell.w > plan.cols && cell.row + cell.h > plan.rows && "is-last"]}
        data-tile={cell.id}
        style:grid-area={`${cell.row} / ${cell.col} / span ${cell.h} / span ${cell.w}`}
      >
        <MetricCard metric={card} />
        {#if editing}
          <div class="tools">
            <button type="button" class="grip" aria-label={`Переставить «${card.label}»`} onpointerdown={(e) => startMove(e, cell.id)}
              onpointermove={onMove} onpointerup={endMove} onpointercancel={() => { moving = null; }} onkeydown={(e) => onMoveKey(e, cell.id)}>
              <svg viewBox="0 0 12 16" width="10" height="13" fill="currentColor" aria-hidden="true">
                <circle cx="3.5" cy="3" r="1.3"/><circle cx="8.5" cy="3" r="1.3"/>
                <circle cx="3.5" cy="8" r="1.3"/><circle cx="8.5" cy="8" r="1.3"/>
                <circle cx="3.5" cy="13" r="1.3"/><circle cx="8.5" cy="13" r="1.3"/>
              </svg>
            </button>
            <button type="button" aria-label={`Убрать «${card.label}»`} onpointerdown={(e) => e.stopPropagation()}
              onclick={() => change(list.filter((tile) => tile.id !== cell.id))}>{@html icon("x")}</button>
          </div>
          <button type="button" class="corner" aria-label={`Размер «${card.label}»: ${cell.w} на ${cell.h}`} onpointerdown={(e) => startResize(e, cell)}
            onpointermove={onResize} onpointerup={() => { resizing = null; }} onpointercancel={() => { resizing = null; }} onkeydown={(e) => onResizeKey(e, cell)}></button>
        {/if}
      </div>
    {/each}
  </div>
{:else}
  <p class="card none">{editing ? "Плиток нет. Добавьте их списком «+ Плитка»." : "Плиток нет. Добавьте их в настройке главной."}</p>
{/if}

<style>
  .metric-tiles {
    flex: 1; min-height: 0; display: grid; gap: clamp(6px, 1.6cqi, 14px);
    grid-template: repeat(var(--rows), minmax(0, 1fr)) / repeat(var(--cols), minmax(0, 1fr));
  }
  .none { display: grid; place-content: center; margin: 0; padding: 12px; text-align: center; font-size: 13px; color: var(--fg2); }
  .metric-tile { position: relative; min-width: 0; min-height: 0; container: tile / size; border-radius: var(--radius, 16px); }

  /* Плитка подстраивается под свой размер: в низкой график справа, в остальных снизу под числом. */
  .metric-tiles .metric-tile :global(.kpi) {
    display: flex; flex-direction: column; justify-content: flex-start; height: 100%; min-height: 0;
    gap: clamp(1px, 1.5cqh, 6px); padding: clamp(8px, 9cqh, 16px) clamp(8px, 9cqi, 18px);
  }
  .metric-tiles .metric-tile :global(.kpi .label) { font-size: clamp(10.5px, 7cqi, 13px); line-height: 1.3; }
  .metric-tiles .metric-tile :global(.kpi .value b) { font-size: clamp(15px, min(15cqi, 14px + 9cqh), 44px); line-height: 1.15; }
  .metric-tiles .metric-tile :global(.kpi .value .word) { font-size: clamp(13px, min(10cqi, 11px + 5cqh), 30px); }
  .metric-tiles .metric-tile :global(.kpi .value span) { font-size: clamp(10px, 7cqi, 13px); }
  .metric-tiles .metric-tile :global(.kpi .spark) { height: 34%; }
  @container tile (max-height: 88px) {
    .metric-tiles .metric-tile :global(.kpi) { justify-content: center; gap: 1px; padding: 4px clamp(6px, 7cqi, 12px); }
    .metric-tiles .metric-tile :global(.kpi .label) { font-size: 11px; }
    .metric-tiles .metric-tile :global(.kpi .value b) { font-size: clamp(14px, 32cqh, 22px); }
    .metric-tiles .metric-tile :global(.kpi .value .word) { font-size: clamp(12px, 24cqh, 16px); line-height: 1.4; }
    .metric-tiles .metric-tile :global(.kpi .spark) { left: auto; right: 0; width: 38%; height: 60%; opacity: .5; }
  }

  @container tile (max-height: 88px) and (max-width: 260px) {
    .metric-tiles .metric-tile :global(.kpi .detail) { display: none; }
  }

  .tools {
    position: absolute; z-index: 3; top: 5px; right: 5px; display: flex; border-radius: 999px; pointer-events: auto;
    background: var(--raise); box-shadow: 0 0 0 1px color-mix(in srgb, var(--fg) 14%, transparent);
  }
  .tools button { display: grid; place-items: center; width: 24px; height: 22px; padding: 0; border: 0; border-radius: 999px; background: none; color: var(--fg2); cursor: pointer; }
  .tools button:hover { color: var(--fg); }
  .tools button:last-child:hover { color: var(--bad); }
  .tools :global(.ic) { width: 13px; height: 13px; }
  .tools .grip { cursor: grab; touch-action: none; }
  .corner {
    position: absolute; z-index: 3; right: 0; bottom: 0; width: 28px; height: 28px; padding: 0; border: 0; background: none;
    pointer-events: auto; touch-action: none; cursor: nwse-resize;
  }
  .corner::after {
    content: ""; position: absolute; right: 5px; bottom: 5px; width: 10px; height: 10px; border: solid color-mix(in srgb, var(--fg) 42%, transparent);
    border-width: 0 2.5px 2.5px 0; border-bottom-right-radius: 7px;
  }
  .corner:is(:hover, :active, :focus-visible)::after { border-color: var(--acc); }
  /* В правом нижнем углу виджета лежит его собственная ручка размера. */
  :global(.custom-grid:not(.is-mobile-grid)) .is-last .corner { right: 14px; bottom: 14px; }
  .is-moving { opacity: .45; }
  .is-target { outline: 2px solid var(--acc); outline-offset: 2px; }
  @media (max-width: 860px) {
    .tools button { width: 32px; height: 30px; }
    .corner { width: 34px; height: 34px; }
  }
</style>
