<script>
  import { onMount } from "svelte";
  import { api, icon, toast } from "#helpers/core.js";
  import { speaker } from "#state/panelState.js";

  let loading = $state(true);
  let busy = $state("");
  let zigbeeDevices = $state.raw([]);
  let zigbeeScenarios = $state.raw([]);
  let haEntities = $state.raw([]);

  let haConfigured = $derived(Boolean($speaker?.home_assistant?.configured));

  async function load() {
    loading = true;
    try {
      const [zb, ha] = await Promise.all([
        api("GET", "/api/home").catch(() => null),
        haConfigured ? api("GET", "/api/homeassistant/panel").catch(() => null) : Promise.resolve(null),
      ]);
      zigbeeDevices = (zb?.devices || []).filter((d) => ["light", "switch", "socket", "relay", "outlet"].includes(d.kind) || d.state?.on !== undefined).slice(0, 24);
      zigbeeScenarios = (zb?.scenarios || []).slice(0, 16);
      haEntities = (ha?.entities || [])
        .filter((e) => {
          const dom = String(e.entity_id || "").split(".")[0];
          return ["light", "switch", "fan", "scene", "script", "input_boolean"].includes(dom);
        })
        .slice(0, 24);
    } finally {
      loading = false;
    }
  }

  export function refresh() {
    if (!busy && !loading) void load();
  }

  onMount(() => { void load(); });

  async function toggleZigbee(d) {
    busy = "zb:" + d.id;
    try {
      const next = !Boolean(d.state?.on);
      await api("POST", `/api/home/devices/${encodeURIComponent(d.id)}/control`, { on: next });
      await load();
    } catch (e) { toast(e.message, true); }
    finally { busy = ""; }
  }

  async function runZigbeeScenario(sc) {
    busy = "sc:" + sc.id;
    try {
      await api("POST", `/api/home/scenarios/${encodeURIComponent(sc.id)}/run`, {});
      toast(`Сценарий «${sc.name}» запущен`);
    } catch (e) { toast(e.message, true); }
    finally { busy = ""; }
  }

  async function toggleHa(e) {
    busy = "ha:" + e.entity_id;
    const dom = String(e.entity_id || "").split(".")[0];
    const isAction = dom === "scene" || dom === "script";
    const action = isAction ? "turn_on" : (e.state === "on" ? "turn_off" : "turn_on");
    try {
      await api("POST", "/api/homeassistant/control", { entity_id: e.entity_id, action });
      if (isAction) toast(`Запущено: ${e.name || e.entity_id}`);
      await load();
    } catch (err) { toast(err.message, true); }
    finally { busy = ""; }
  }

  let hasAny = $derived(zigbeeDevices.length > 0 || zigbeeScenarios.length > 0 || haEntities.length > 0);
</script>

<section class="card hw-home" aria-label="Умный дом">
  <div class="card-head">
    <h2>{@html icon("home")} Умный дом</h2>
    <div class="hw-h-act">
      <button type="button" class="ib" disabled={loading} onclick={() => load()} aria-label="Обновить">{@html icon("refresh")}</button>
      <a class="btn sm ghost" href="/home-assistant">Все</a>
    </div>
  </div>
  {#if loading && !hasAny}
    <p class="muted">Загружаю устройства…</p>
  {:else if !hasAny}
    <p class="muted">Подключите <a class="lnk" href="/home-assistant">Home Assistant или Zigbee</a>, чтобы управлять светом и сценариями прямо с главной.</p>
  {:else}
    <div class="hw-tiles">
      {#each zigbeeDevices as d (d.id)}
        {@const on = Boolean(d.state?.on)}
        <button type="button" class="hw-tile" class:on disabled={busy === "zb:" + d.id} onclick={() => toggleZigbee(d)}>
          <span class="hw-dot" class:on></span>
          <b>{d.name || d.id}</b>
          <small>{on ? "Вкл" : "Выкл"}</small>
        </button>
      {/each}
      {#each zigbeeScenarios as sc (sc.id)}
        <button type="button" class="hw-tile" disabled={busy === "sc:" + sc.id} onclick={() => runZigbeeScenario(sc)}>
          {@html icon("bolt")}
          <b>{sc.name}</b>
          <small>Сценарий</small>
        </button>
      {/each}
      {#each haEntities as e (e.entity_id)}
        {@const dom = String(e.entity_id || "").split(".")[0]}
        {@const on = e.state === "on"}
        <button type="button" class="hw-tile" class:on disabled={busy === "ha:" + e.entity_id} onclick={() => toggleHa(e)}>
          <span class="hw-dot" class:on></span>
          <b>{e.name || e.attributes?.friendly_name || e.entity_id}</b>
          <small>{dom === "scene" || dom === "script" ? "Запуск" : on ? "Вкл" : "Выкл"}</small>
        </button>
      {/each}
    </div>
  {/if}
</section>

<style>
  .hw-home { container-type: size; display: flex; flex-direction: column; gap: 12px; height: 100%; min-height: 0; overflow: hidden; }
  .hw-home > .card-head { margin-bottom: 0; flex: none; flex-wrap: nowrap; gap: 6px; }
  .hw-home > .card-head h2 { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; min-width: 0; }
  .hw-h-act { display: flex; align-items: center; gap: 4px; flex: none; }
  .hw-tiles { display: grid; grid-template-columns: repeat(auto-fill, minmax(126px, 1fr)); align-content: start; gap: 8px; flex: 1; min-height: 0; overflow-y: auto; scrollbar-width: none; }
  .hw-tiles::-webkit-scrollbar { display: none; }
  .hw-tile { display: grid; gap: 3px; text-align: left; padding: 10px 12px; border-radius: 12px; border: 1px solid var(--soft-line); background: var(--raise); cursor: pointer; transition: border-color .15s, background-color .15s; min-width: 0; }
  .hw-tile:hover { border-color: var(--line3); }
  .hw-tile.on { border-color: var(--acc); background: color-mix(in srgb, var(--acc) 14%, var(--raise)); }
  .hw-tile b { font-size: 13px; font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .hw-tile small { font-size: 11.5px; color: var(--fg2); }
  .hw-dot { width: 8px; height: 8px; border-radius: 50%; background: var(--fg3); flex: none; }
  .hw-dot.on { background: var(--ok); }
  @container (max-width: 280px) {
    .hw-home > .card-head h2 { font-size: 14px; }
    .hw-tiles { grid-template-columns: repeat(auto-fill, minmax(100px, 1fr)); gap: 6px; }
    .hw-tile { padding: 7px 9px; gap: 2px; }
    .hw-tile b { font-size: 12px; }
  }
  @container (max-height: 170px) {
    .hw-home { gap: 6px; padding: 10px 12px; }
    .hw-tiles { grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 6px; overflow: hidden; }
    .hw-tile { display: flex; align-items: center; gap: 7px; padding: 8px 10px; border-radius: 10px; }
    .hw-tile b { font-size: 12.5px; flex: 1; min-width: 0; }
    .hw-tile small { display: none; }
    .hw-tile :global(.ic) { width: 14px; height: 14px; flex: none; }
    .hw-tile:nth-child(n+5) { display: none; }
  }
  @container (max-height: 125px) {
    .hw-tile { padding: 6px 8px; }
    .hw-tile:nth-child(n+3) { display: none; }
  }
  @container (min-height: 320px) {
    .hw-tiles { grid-template-columns: repeat(auto-fill, minmax(126px, 1fr)); gap: 9px; }
    .hw-tile { padding: 11px 12px; gap: 4px; }
    .hw-tile b { font-size: 13.5px; }
  }
</style>
