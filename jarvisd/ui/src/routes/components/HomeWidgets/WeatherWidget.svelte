<script>
  import { onMount } from "svelte";
  import { api, icon } from "#helpers/core.js";

  const WMO = {
    0: "Ясно", 1: "Преимущественно ясно", 2: "Переменная облачность", 3: "Пасмурно",
    45: "Туман", 48: "Изморозь", 51: "Лёгкая морось", 53: "Морось", 55: "Сильная морось",
    61: "Небольшой дождь", 63: "Дождь", 65: "Сильный дождь",
    71: "Небольшой снег", 73: "Снег", 75: "Сильный снег", 77: "Снежная крупа",
    80: "Ливень", 81: "Сильный ливень", 82: "Очень сильный ливень",
    85: "Снегопад", 86: "Сильный снегопад", 95: "Гроза", 96: "Гроза с градом", 99: "Сильная гроза",
  };

  let data = $state.raw(null);
  let loading = $state(true);
  let error = $state("");

  async function load(fresh = false) {
    loading = true;
    error = "";
    try {
      data = await api("GET", `/api/panel/weather${fresh ? "?fresh=1" : ""}`);
    } catch (e) {
      error = e.message;
    } finally {
      loading = false;
    }
  }

  export function refresh() {
    if (!loading && !data) void load(false);
  }

  onMount(() => { void load(false); });

  const dayName = (iso, idx) => {
    if (idx === 0) return "Сегодня";
    if (idx === 1) return "Завтра";
    try {
      return new Intl.DateTimeFormat("ru-RU", { weekday: "short", day: "numeric" }).format(new Date(iso + "T12:00:00"));
    } catch { return iso; }
  };

  let temp = $derived(data?.current?.temperature_2m != null ? `${Math.round(data.current.temperature_2m)}°` : "—");
  let feelsVal = $derived(data?.current?.apparent_temperature != null ? `${Math.round(data.current.apparent_temperature)}°` : "");
  let feels = $derived(feelsVal ? `Ощущается как ${feelsVal}` : "");
  let desc = $derived(WMO[data?.current?.weather_code] || "Погода");
  let wind = $derived(data?.current?.wind_speed_10m != null ? `${Math.round(data.current.wind_speed_10m)} км/ч` : "");
  let hum = $derived(data?.current?.relative_humidity_2m != null ? `${Math.round(data.current.relative_humidity_2m)}%` : "");

  let hourlySlots = $derived.by(() => {
    const times = data?.hourly?.time || [];
    const temps = data?.hourly?.temperature_2m || [];
    const probs = data?.hourly?.precipitation_probability || [];
    if (!times.length) return [];
    const nowIso = data?.current?.time || "";
    let start = nowIso ? times.findIndex((t) => t >= nowIso) : 0;
    if (start < 0) start = 0;
    const out = [];
    for (let i = start + 1; i < times.length && out.length < 6; i += 3) {
      const hh = String(times[i] || "").slice(11, 16);
      out.push({
        time: hh || `+${out.length * 3}ч`,
        temp: temps[i] != null ? `${Math.round(temps[i])}°` : "—",
        prob: probs[i] != null && probs[i] > 0 ? `${Math.round(probs[i])}%` : "",
      });
    }
    return out;
  });

  let days = $derived.by(() => {
    const t = data?.daily?.time || [];
    const mx = data?.daily?.temperature_2m_max || [];
    const mn = data?.daily?.temperature_2m_min || [];
    const wc = data?.daily?.weather_code || [];
    const pr = data?.daily?.precipitation_probability_max || [];
    return t.slice(0, 7).map((d, i) => ({
      name: dayName(d, i),
      max: mx[i] != null ? `${Math.round(mx[i])}°` : "—",
      min: mn[i] != null ? `${Math.round(mn[i])}°` : "—",
      desc: WMO[wc[i]] || "",
      prob: pr[i] != null && pr[i] >= 15 ? `${Math.round(pr[i])}%` : "",
    }));
  });
</script>

<section class="card hw-weather" aria-label="Погода">
  <div class="card-head">
    <h2>{@html icon("cloud")} {data?.city || "Погода"}</h2>
    <button type="button" class="ib" disabled={loading} onclick={() => load(true)} aria-label="Обновить погоду">
      {@html icon("refresh")}
    </button>
  </div>
  {#if loading && !data}
    <p class="muted">Загружаю погоду…</p>
  {:else if error}
    <p class="err">{error}</p>
  {:else if data && !data.configured}
    <p class="muted">Укажите город в <a class="lnk" href="/speaker#system">настройках колонки</a>, чтобы видеть погоду.</p>
  {:else if data}
    <div class="hw-w-now">
      <b>{temp}</b>
      <div class="hw-w-meta">
        <span>{desc}</span>
        <small class="hw-w-inline-sub">{[feels, wind && `Ветер ${wind}`, hum && `Влажн. ${hum}`].filter(Boolean).join(" · ")}</small>
      </div>
    </div>

    <div class="hw-w-stats">
      {#if feelsVal}<div class="hw-w-stat"><small>Ощущается</small><b>{feelsVal}</b></div>{/if}
      {#if wind}<div class="hw-w-stat"><small>Ветер</small><b>{wind}</b></div>{/if}
      {#if hum}<div class="hw-w-stat"><small>Влажность</small><b>{hum}</b></div>{/if}
    </div>

    {#if hourlySlots.length}
      <div class="hw-w-hourly">
        {#each hourlySlots as h (h.time)}
          <div class="hw-w-hr">
            <small>{h.time}</small>
            <b>{h.temp}</b>
            {#if h.prob}<span class="hw-w-prob">{h.prob}</span>{/if}
          </div>
        {/each}
      </div>
    {/if}

    {#if days.length}
      <div class="hw-w-days">
        {#each days as d, i (d.name + i)}
          <div class="hw-w-day">
            <span>{d.name}</span>
            <small>{d.desc}{#if d.prob}{' · '}{d.prob}{/if}</small>
            <b>{d.min} / {d.max}</b>
          </div>
        {/each}
      </div>
    {/if}
  {/if}
</section>

<style>
  .hw-weather {
    container-type: size;
    display: flex;
    flex-direction: column;
    gap: clamp(6px, 2.2cqh, 12px);
    height: 100%;
    min-height: 0;
    overflow: hidden;
  }
  .hw-weather > .card-head { margin-bottom: 0; flex: none; }
  .hw-w-now { display: flex; align-items: center; gap: clamp(12px, 4cqi, 20px); flex: none; }
  .hw-w-now b {
    font-size: clamp(32px, min(14cqi, 13cqh), 54px);
    line-height: 1;
    font-weight: 800;
    letter-spacing: -.03em;
    font-variant-numeric: tabular-nums;
  }
  .hw-w-meta { display: grid; gap: 3px; min-width: 0; }
  .hw-w-meta span { font-size: clamp(14px, 4.2cqi, 17px); font-weight: 650; }
  .hw-w-meta small { font-size: clamp(11.5px, 3.3cqi, 13px); color: var(--fg2); line-height: 1.35; }

  /* Детальные карточки параметров — появляются при большой высоте */
  .hw-w-stats {
    display: none;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 6px;
    flex: none;
  }
  .hw-w-stat {
    display: grid; gap: 1px; padding: 6px 9px;
    border-radius: 10px; background: var(--raise); border: 1px solid var(--soft-line);
  }
  .hw-w-stat small { font-size: 11px; color: var(--fg2); }
  .hw-w-stat b { font-size: 13.5px; font-weight: 700; font-variant-numeric: tabular-nums; }

  /* Почасовая лента — появляется на высоких виджетах */
  .hw-w-hourly {
    display: none;
    grid-template-columns: repeat(6, minmax(0, 1fr));
    gap: 5px;
    padding: 6px 0 2px;
    border-top: 1px solid var(--soft-line);
    flex: none;
  }
  .hw-w-hr {
    display: grid; justify-items: center; gap: 2px;
    padding: 5px 3px; border-radius: 9px; background: var(--raise);
  }
  .hw-w-hr small { font-size: 10.5px; color: var(--fg2); font-variant-numeric: tabular-nums; }
  .hw-w-hr b { font-size: 13px; font-weight: 700; font-variant-numeric: tabular-nums; }
  .hw-w-prob { font-size: 10px; color: var(--acc-ink); font-weight: 600; }

  /* Прогноз по дням — адаптирует число видимых дней и растягивается по высоте */
  .hw-w-days {
    display: flex;
    flex-direction: column;
    justify-content: space-between;
    gap: 2px;
    padding-top: 6px;
    border-top: 1px solid var(--soft-line);
    flex: 1;
    min-height: 0;
    overflow: hidden;
  }
  .hw-w-day {
    display: grid;
    grid-template-columns: minmax(66px, auto) minmax(0, 1fr) auto;
    gap: 8px;
    align-items: center;
    font-size: clamp(12px, 3.4cqi, 13.5px);
    line-height: 1.3;
    padding: 1px 0;
  }
  .hw-w-day span { text-transform: capitalize; font-weight: 550; white-space: nowrap; }
  .hw-w-day small { color: var(--fg2); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .hw-w-day b { font-weight: 650; font-variant-numeric: tabular-nums; white-space: nowrap; }

  /* Компактный режим (S, высота <= 190px): текущая погода + 3 компактных показателя */
  @container (max-height: 190px) {
    .hw-weather { justify-content: space-between; padding: 12px 14px; gap: 6px; }
    .hw-w-days { display: none; }
    .hw-w-stats { display: grid; }
    .hw-w-inline-sub { display: none; }
    .hw-w-stat { padding: 5px 8px; }
    .hw-w-now b { font-size: clamp(26px, min(13cqi, 24cqh), 42px); }
  }
  @container (max-height: 122px), (max-height: 190px) and (max-width: 265px) {
    .hw-weather { padding: 10px 12px; gap: 4px; }
    .hw-w-stats { display: none; }
    .hw-w-inline-sub { display: block; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
    .hw-w-now b { font-size: clamp(24px, min(13cqi, 24cqh), 34px); }
  }
  @container (max-width: 280px) {
    .hw-w-hourly { grid-template-columns: repeat(4, minmax(0, 1fr)); }
    .hw-w-hr:nth-child(n+5) { display: none; }
    .hw-w-stat { padding: 5px 6px; }
    .hw-w-stat small { font-size: 10px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
    .hw-w-stat b { font-size: 12px; white-space: nowrap; }
  }
  /* Средний режим (M, 191..275px): 3 дня */
  @container (min-height: 191px) and (max-height: 275px) {
    .hw-w-day:nth-child(n+4) { display: none; }
  }
  /* Большой режим (L, 276..360px): до 5 дней */
  @container (min-height: 276px) and (max-height: 360px) {
    .hw-w-day:nth-child(n+6) { display: none; }
  }
  /* XL (361..440px): почасовка + до 5 дней */
  @container (min-height: 361px) {
    .hw-w-hourly { display: grid; }
  }
  @container (min-height: 361px) and (max-height: 440px) {
    .hw-w-day:nth-child(n+6) { display: none; }
  }
  /* XXL (>= 441px): карточки параметров + почасовка + все 7 дней */
  @container (min-height: 441px) {
    .hw-w-stats { display: grid; }
    .hw-w-inline-sub { display: none; }
    .hw-w-days { justify-content: space-evenly; }
  }
</style>
