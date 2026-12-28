<script>
  // Иконки панели: как в теме, стандартные или свой набор; загрузка и образец с именами.
  import { onMount } from "svelte";
  import { ICONS, icon, plural, toast } from "#helpers/core.js";
  import { ICON_NAMES, LINE_ATTRS, SHAPE_ATTRS, packFile, readPack } from "#helpers/iconPack.js";
  import { STANDARD, addIconPack, chooseIconPack, loadIconPack, loadIconPacks, removeIconPack } from "#state/iconPack.js";
  import { SHAPES } from "../../home-assistant/components/model.js";

  const PREVIEW = ["home", "music", "grid", "tune", "mic", "speaker", "sun", "cloud", "clock", "heart", "shield", "bolt"];
  // Меняется, когда сменили тему или её набор: тогда перечитываем список.
  let { themeKey = "" } = $props();
  const standard = { id: STANDARD, name: "Стандартные", note: "YaJarvis", preview: ICONS };
  let data = $state.raw({ active: "", packs: [] });
  let busy = $state("");
  let confirmId = $state("");
  let confirmTimer;
  let fileInput = $state();
  let fromTheme = $derived(data.packs.find((pack) => pack.id === data.theme?.icon_pack));
  let rows = $derived([
    { id: "", name: "Как в теме", note: `${data.theme?.name || "Тема"}: ${fromTheme ? `набор «${fromTheme.name}»` : "стандартные иконки"}`, preview: fromTheme?.preview || ICONS },
    standard,
    ...data.packs.map((pack) => ({ ...pack, own: true, note: [pack.author, `${pack.count} ${plural(pack.count, "иконка", "иконки", "иконок")}`].filter(Boolean).join(" · ") })),
  ]);

  onMount(() => () => clearTimeout(confirmTimer));
  $effect(() => {
    void themeKey;
    void refresh().catch((e) => toast(e.message, true));
  });

  async function refresh() { data = await loadIconPacks(); }

  async function run(name, work) {
    if (busy) return;
    busy = name;
    try {
      await work();
      await refresh();
    } catch (e) { toast(e.message, true); }
    finally { busy = ""; }
  }

  function onFiles(event) {
    const files = [...event.currentTarget.files];
    event.currentTarget.value = "";
    if (!files.length) return;
    void run("add", async () => {
      const res = await addIconPack(await readPack(files));
      const count = res.pack.count;
      toast(`Набор «${res.pack.name}» включён: ${count} ${plural(count, "иконка", "иконки", "иконок")}`
        + (res.skipped.length ? `, не прочитано ${res.skipped.length}` : ""));
    });
  }

  function remove(pack) {
    clearTimeout(confirmTimer);
    if (confirmId !== pack.id) {
      confirmId = pack.id;
      confirmTimer = setTimeout(() => { confirmId = ""; }, 4000);
      return;
    }
    confirmId = "";
    void run(pack.id, async () => { await removeIconPack(pack.id); toast("Набор удалён"); });
  }

  function save(name, text) {
    const link = document.createElement("a");
    link.href = URL.createObjectURL(new Blob([text], { type: "application/json" }));
    link.download = name + ".json";
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 10_000);
  }

  function download(pack) {
    if (!pack.own) {
      const shapes = Object.fromEntries(Object.keys(ICON_NAMES).filter((n) => ICONS[n] || SHAPES[n]).map((n) => [n, ICONS[n] || SHAPES[n]]));
      return save("yajarvis-icons", packFile("Мои иконки", shapes, "", LINE_ATTRS));
    }
    void run(pack.id, async () => {
      const full = await loadIconPack(pack.id);
      save(pack.id, packFile(full.name, full.icons, full.author || "", SHAPE_ATTRS));
    });
  }
</script>

<section class="sec" id="icons">
  <div class="sec-h">
    <h2>Иконки</h2>
    <p>Свой выбор здесь важнее темы. Чего в наборе нет, остаётся стандартным.</p>
  </div>
  <div class="sec-b">
    <div class="f">
      <label for="icons-file">Добавить набор</label>
      <span class="ctl">
        <input type="file" bind:this={fileInput} accept=".zip,.json,.svg" multiple hidden onchange={onFiles}>
        <button id="icons-file" type="button" class="btn" disabled={!!busy} onclick={() => fileInput.click()}>
          {busy === "add" ? "Читаю…" : "Выбрать файлы"}
        </button>
      </span>
      <small>ZIP с SVG, набор Iconify в JSON или несколько SVG. Подходят Lucide, Tabler, Phosphor, Material, Remix и другие: нужное найдётся по именам файлов.</small>
    </div>
    {#each rows as pack (pack.id)}
      {@const active = (data.active || "") === pack.id}
      <div class="pack">
        <div class="pack-t">
          <b>{pack.name}</b>
          {#if active}<span class="badge">включён</span>{/if}
          <small>{pack.note}</small>
        </div>
        <div class="pack-i" aria-hidden="true">
          {#each PREVIEW as name (name)}
            <svg class={["ic", !pack.preview[name] && "none"]} viewBox="0 0 24 24">{@html pack.preview[name] || ICONS[name]}</svg>
          {/each}
        </div>
        <div class="pack-a">
          {#if !active}<button type="button" class="btn primary" disabled={!!busy} onclick={() => run(pack.id || "theme", () => chooseIconPack(pack.id))}>Включить</button>{/if}
          {#if pack.id}<button type="button" class="btn" disabled={!!busy} onclick={() => download(pack)}>{pack.own ? "Скачать" : "Скачать образец"}</button>{/if}
          {#if pack.own}
            <button type="button" class={["btn", "danger", confirmId !== pack.id && "ghost"]} disabled={!!busy} aria-label={"Удалить набор " + pack.name} onclick={() => remove(pack)}>
              {#if confirmId === pack.id}Удалить?{:else}{@html icon("trash")}{/if}
            </button>
          {/if}
        </div>
      </div>
    {/each}
  </div>
</section>

<style>
  .pack { display: grid; grid-template-columns: minmax(130px, 1fr) auto auto; align-items: center; gap: 8px 20px; }
  .pack-t { display: flex; align-items: center; flex-wrap: wrap; gap: 2px 8px; min-width: 0; }
  .pack-t b { font-weight: 600; font-size: 14px; overflow-wrap: anywhere; }
  .pack-t .badge { color: var(--acc-ink); background: var(--acc-soft); border: 1px solid color-mix(in srgb, var(--acc) 45%, transparent); }
  .pack-t small { flex-basis: 100%; color: var(--fg2); font-size: 12.5px; }
  .pack-i { display: flex; flex-wrap: wrap; gap: 6px 10px; color: var(--fg); }
  .pack-i .ic { width: 19px; height: 19px; }
  /* Этих значков в наборе нет: останутся стандартные. */
  .pack-i .none { opacity: .3; }
  .pack-a { display: flex; gap: 8px; justify-content: flex-end; }
  @container (max-width: 780px) {
    .pack { grid-template-columns: minmax(0, 1fr) auto; }
    .pack-i { grid-row: 2; grid-column: 1 / -1; }
  }
  @media (max-width: 560px) {
    .pack { grid-template-columns: minmax(0, 1fr); }
    .pack-i { flex-wrap: nowrap; justify-content: space-between; gap: 4px; }
    #icons-file { flex: 1; }
    .pack-a { justify-content: stretch; }
    .pack-a .btn { flex: 1; min-height: 42px; }
    .pack-a .btn:has(:global(.ic)) { flex: none; }
  }
</style>
