<script>
  import { onMount } from "svelte";
  import { icon } from "#helpers/core.js";
  import { speaker } from "#state/panelState.js";

  let now = $state(new Date());
  let tz = $derived($speaker?.settings?.timezone || "");
  let city = $derived($speaker?.settings?.city || "");
  let dnd = $derived(Boolean($speaker?.settings?.dnd_now));
  let night = $derived(Boolean($speaker?.settings?.night_now));

  onMount(() => {
    const id = setInterval(() => { now = new Date(); }, 1000);
    return () => clearInterval(id);
  });

  function formatWithTz(options) {
    try {
      return new Intl.DateTimeFormat("ru-RU", tz ? { ...options, timeZone: tz } : options).format(now);
    } catch {
      return new Intl.DateTimeFormat("ru-RU", options).format(now);
    }
  }

  let hm = $derived(formatWithTz({ hour: "2-digit", minute: "2-digit" }));
  let sec = $derived(formatWithTz({ second: "2-digit" }).padStart(2, "0"));
  let weekday = $derived(formatWithTz({ weekday: "long" }));
  let dateLine = $derived(formatWithTz({ day: "numeric", month: "long", year: "numeric" }));
  let dayProgress = $derived.by(() => {
    const h = Number(formatWithTz({ hour: "2-digit", hour12: false })) || 0;
    const m = Number(formatWithTz({ minute: "2-digit" })) || 0;
    return Math.round(((h * 60 + m) / 1440) * 100);
  });
  let weekNum = $derived.by(() => {
    const d = new Date(Date.UTC(now.getFullYear(), now.getMonth(), now.getDate()));
    const dayNum = d.getUTCDay() || 7;
    d.setUTCDate(d.getUTCDate() + 4 - dayNum);
    const yearStart = new Date(Date.UTC(d.getUTCFullYear(), 0, 1));
    return Math.ceil((((d - yearStart) / 86400000) + 1) / 7);
  });
  let uptimeLabel = $derived.by(() => {
    const s = Number($speaker?.sys?.uptime_s || 0);
    if (!s) return "—";
    const d = Math.floor(s / 86400);
    const h = Math.floor((s % 86400) / 3600);
    const m = Math.floor((s % 3600) / 60);
    if (d > 0) return `${d} д ${h} ч`;
    return h > 0 ? `${h} ч ${m} мин` : `${m} мин`;
  });
  let tzShort = $derived((tz || "Локально").split("/").pop().replaceAll("_", " "));
</script>

<section class="card hw-clock" aria-label="Часы">
  <div class="card-head">
    <h2>{@html icon("clock")} Часы</h2>
    <div class="hw-badges">
      {#if city}<span class="badge">{city}</span>{/if}
      {#if night}<span class="badge">Ночной</span>{/if}
      {#if dnd}<span class="badge acc">Не беспокоить</span>{/if}
    </div>
  </div>
  <div class="hw-clock-center">
    <div class="hw-time"><b>{hm}</b><span>:{sec}</span></div>
    <div class="hw-date"><b>{weekday}</b><span>{dateLine}</span></div>
  </div>
  <div class="hw-clock-stats">
    <div class="hw-cstat"><small>Неделя</small><b>№ {weekNum}</b></div>
    <div class="hw-cstat"><small>Пояс</small><b>{tzShort}</b></div>
    <div class="hw-cstat"><small>В работе</small><b>{uptimeLabel}</b></div>
  </div>
  <div class="hw-day-prog">
    <div class="hw-day-prog-top"><small>День прошёл</small><small>{dayProgress}%</small></div>
    <progress class="bar" value={dayProgress} max="100"></progress>
  </div>
</section>

<style>
  .hw-clock {
    container-type: size;
    display: flex;
    flex-direction: column;
    justify-content: space-between;
    gap: clamp(6px, 2.5cqh, 14px);
    height: 100%;
    min-height: 0;
    overflow: hidden;
  }
  .hw-clock > .card-head { margin-bottom: 0; flex: none; }
  .hw-badges { display: flex; gap: 6px; flex-wrap: nowrap; min-width: 0; }
  .hw-badges .badge { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .hw-clock-center {
    flex: 1;
    display: flex;
    flex-direction: column;
    justify-content: center;
    gap: clamp(3px, 2cqh, 10px);
    min-height: 0;
  }
  .hw-time { display: flex; align-items: baseline; gap: 4px; font-variant-numeric: tabular-nums; white-space: nowrap; }
  .hw-time b {
    font-size: clamp(24px, min(18cqi, 30cqh), 82px);
    line-height: 1;
    font-weight: 800;
    letter-spacing: -.035em;
  }
  .hw-time span {
    font-size: clamp(14px, min(7cqi, 12cqh), 30px);
    color: var(--fg3);
    font-weight: 650;
  }
  .hw-date {
    display: flex;
    flex-wrap: wrap;
    gap: 2px 8px;
    font-size: clamp(12px, min(4cqi, 6.5cqh), 17px);
    color: var(--fg2);
    line-height: 1.25;
  }
  .hw-date b { text-transform: capitalize; color: var(--fg); font-weight: 650; white-space: nowrap; }
  .hw-date span { white-space: nowrap; }

  .hw-clock-stats {
    display: none;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 8px;
    flex: none;
  }
  .hw-cstat {
    display: grid; gap: 2px; padding: 9px 10px;
    border-radius: 12px; background: var(--raise); border: 1px solid var(--soft-line);
    min-width: 0;
  }
  .hw-cstat small { font-size: 11px; color: var(--fg2); white-space: nowrap; }
  .hw-cstat b { font-size: 13.5px; font-weight: 700; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }

  .hw-day-prog { display: none; gap: 6px; padding-top: 10px; border-top: 1px solid var(--soft-line); flex: none; }
  .hw-day-prog-top { display: flex; justify-content: space-between; font-size: 12px; color: var(--fg2); font-variant-numeric: tabular-nums; }
  .hw-day-prog progress.bar { width: 100%; height: 6px; }

  @container (max-height: 155px) {
    .hw-clock { padding: 10px 12px; gap: 4px; }
    .hw-time b { font-size: clamp(22px, min(15cqi, 28cqh), 34px); }
    .hw-time span { font-size: clamp(12px, 6cqi, 16px); }
    .hw-date { font-size: 11.5px; flex-wrap: nowrap; overflow: hidden; text-overflow: ellipsis; }
  }
  @container (min-height: 205px) {
    .hw-clock-center { align-items: center; text-align: center; }
    .hw-date { justify-content: center; }
    .hw-day-prog { display: grid; }
  }
  @container (min-height: 330px) {
    .hw-clock-stats { display: grid; }
  }
</style>
