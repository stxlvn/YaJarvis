<script>
  import { onMount } from "svelte";
  import { ask } from "#helpers/ask.js";
  import { api, toast } from "#helpers/core.js";
  import { showGate } from "#state/panelState.js";

  const controller = new AbortController();
  const { signal } = controller;

  let st = $state.raw(null);
  let busy = $state("");
  let failed = $state(false);

  let statusText = $derived(
    failed ? "Не удалось проверить состояние"
      : !st ? "Проверяю…"
      : !st.available ? "Программа для Windows не встроена в эту сборку"
      : st.playing ? `Звук идёт с «${st.computer || "ПК"}» (запас ${st.reserve_ms} мс)`
      : st.connected ? `Подключён «${st.computer || "ПК"}», звука нет`
      : "Компьютер не подключён",
  );

  async function refresh() {
    try {
      st = await api("GET", "/api/sound/computer/status", undefined, { signal });
      failed = false;
    } catch {
      if (!signal.aborted) failed = true;
    }
  }

  async function downloadApp() {
    if (busy) return;
    busy = "download";
    try {
      const response = await fetch("/api/sound/computer/app", { credentials: "same-origin", signal });
      if (response.status === 401 || response.status === 428) {
        const d = await response.json().catch(() => ({}));
        showGate(d.setup);
        throw new Error(d.error || "Нужно войти");
      }
      if (!response.ok) {
        const d = await response.json().catch(() => ({}));
        throw new Error(d.error || `Ошибка ${response.status}`);
      }
      const blob = await response.blob();
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = "YaJarvis Звук.exe";
      document.body.appendChild(a);
      a.click();
      a.remove();
      setTimeout(() => URL.revokeObjectURL(url), 1000);
      toast("Программа скачана");
      await refresh();
    } catch (error) {
      if (!signal.aborted) toast(error.message, true);
    } finally {
      busy = "";
    }
  }

  async function resetKey() {
    if (busy) return;
    if (!await ask("Сбросить ключ? Все ранее скачанные программы отключатся, чтобы вернуть звук, скачайте файл заново.")) {
      return;
    }
    busy = "reset";
    try {
      await api("DELETE", "/api/sound/computer/key", undefined, { signal });
      toast("Ключ сброшен");
      await refresh();
    } catch (error) {
      if (!signal.aborted) toast(error.message, true);
    } finally {
      busy = "";
    }
  }

  onMount(() => {
    void refresh();
    let timer = 0;
    let stopped = false;
    const loop = () => {
      if (stopped) return;
      timer = setTimeout(async () => {
        if (!document.hidden && !busy) await refresh();
        loop();
      }, 4000);
    };
    loop();
    return () => {
      stopped = true;
      clearTimeout(timer);
      controller.abort();
    };
  });
</script>

<section class="sec" aria-labelledby="pc-sound-title">
  <div class="sec-h">
    <h2 id="pc-sound-title">Звук с компьютера</h2>
    <p>Передаёт весь звук Windows по домашней сети без сжатия. Стерео, 48 кГц, 16 бит.</p>
  </div>
  <div class="sec-b">
    <div class="f">
      <label for="pc-sound-download">Программа для Windows</label>
      <button id="pc-sound-download" class="btn" type="button" disabled={!!busy || st?.available === false} onclick={downloadApp}>
        {busy === "download" ? "Готовлю…" : "Скачать для Windows"}
      </button>
      <small aria-live="polite">{statusText}</small>
      {#if st?.https_only}
        <small class="err">Включён режим «только HTTPS». Программа для Windows работает по обычному http:// в домашней сети.</small>
      {/if}
    </div>
    {#if st?.key_set}
      <div class="f">
        <label for="pc-sound-reset">Ключ доступа</label>
        <button id="pc-sound-reset" class="btn" type="button" disabled={!!busy} onclick={resetKey}>
          {busy === "reset" ? "Сбрасываю…" : "Сбросить ключ"}
        </button>
        <small>Ключ {st.key_tail || "задан"} разрешает только передачу звука — войти в панель с ним нельзя.</small>
      </div>
    {/if}
    <div class="f">
      <small>Для видео отключите Bluetooth-соединение с колонкой, выберите динамики компьютера и запустите скачанную программу. Задержка зависит от сети. Файл содержит ключ доступа к передаче звука, не пересылайте его.</small>
    </div>
  </div>
</section>
