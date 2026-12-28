<script>
  import { onMount } from "svelte";
  import { api, icon, toast } from "#helpers/core.js";

  let items = $state.raw([]);
  let draft = $state("");
  let busy = $state(false);

  async function load() {
    try {
      const res = await api("GET", "/api/panel/notes");
      items = res.items || [];
    } catch { /* ignore */ }
  }

  onMount(() => { void load(); });

  async function add(event) {
    event?.preventDefault();
    const text = draft.trim();
    if (!text || busy) return;
    busy = true;
    try {
      const res = await api("POST", "/api/panel/notes", { text });
      items = res.items || items;
      draft = "";
    } catch (e) { toast(e.message, true); }
    finally { busy = false; }
  }

  async function toggle(item) {
    try {
      const res = await api("PUT", `/api/panel/notes/${encodeURIComponent(item.id)}`, { done: !item.done });
      items = res.items || items;
    } catch (e) { toast(e.message, true); }
  }

  async function remove(item) {
    try {
      const res = await api("DELETE", `/api/panel/notes/${encodeURIComponent(item.id)}`);
      items = res.items || items;
    } catch (e) { toast(e.message, true); }
  }
</script>

<section class="card hw-notes" aria-label="Заметки">
  <div class="card-head">
    <h2>{@html icon("list")} Заметки</h2>
    <span class="badge">{items.filter((i) => !i.done).length}</span>
  </div>
  <form class="hw-n-form" onsubmit={add}>
    <input type="text" maxlength="500" placeholder="Новая заметка…" bind:value={draft} disabled={busy}>
    <button type="submit" class="btn sm primary" disabled={!draft.trim() || busy} aria-label="Добавить заметку">{@html icon("plus")}</button>
  </form>
  {#if !items.length}
    <p class="muted">Список пуст — добавьте первую заметку.</p>
  {:else}
    <ul class="hw-n-list">
      {#each items as item (item.id)}
        <li class:done={item.done}>
          <button type="button" class="hw-n-chk" onclick={() => toggle(item)} aria-label="Отметить">
            {@html icon(item.done ? "done" : "todo")}
          </button>
          <span>{item.text}</span>
          <button type="button" class="ib hw-n-del" onclick={() => remove(item)} aria-label="Удалить">
            {@html icon("x")}
          </button>
        </li>
      {/each}
    </ul>
    <div class="hw-n-foot">
      <small>Выполнено {items.filter((i) => i.done).length} из {items.length}</small>
      <small>Активных: {items.filter((i) => !i.done).length}</small>
    </div>
  {/if}
</section>

<style>
  .hw-notes { container-type: size; display: flex; flex-direction: column; gap: 10px; height: 100%; min-height: 0; overflow: hidden; }
  .hw-notes > .card-head { margin-bottom: 0; flex: none; }
  .hw-n-form { display: flex; gap: 6px; flex: none; }
  .hw-n-form input { flex: 1; min-width: 0; height: 34px; padding: 0 10px; font-size: 13px; }
  .hw-n-form .btn:disabled { opacity: 1; background: var(--raise); color: var(--fg3); border-color: var(--soft-line); cursor: default; }
  .hw-n-list { list-style: none; margin: 0; padding: 0; display: grid; grid-template-columns: minmax(0, 1fr); align-content: start; gap: 6px; flex: 1; min-height: 0; overflow-y: auto; scrollbar-width: none; }
  .hw-n-list::-webkit-scrollbar { display: none; }
  .hw-n-foot { display: none; justify-content: space-between; gap: 8px; padding-top: 8px; border-top: 1px solid var(--soft-line); font-size: 11.5px; color: var(--fg3); flex: none; }
  .hw-n-list li { display: flex; align-items: center; gap: 8px; padding: 6px 8px; border-radius: 10px; background: var(--raise); font-size: 13px; min-width: 0; overflow: hidden; }
  .hw-n-list li.done span { text-decoration: line-through; color: var(--fg3); }
  .hw-n-list li span { flex: 1; min-width: 0; overflow-wrap: break-word; }
  .hw-n-chk { background: none; border: 0; padding: 0; color: var(--acc); cursor: pointer; display: grid; place-items: center; flex: none; }
  .hw-n-list li.done .hw-n-chk { color: var(--ok); }
  .hw-n-del { width: 28px; height: 28px; opacity: .65; flex: none; }
  .hw-n-del:hover { opacity: 1; }
  @container (max-height: 155px) {
    .hw-notes { gap: 5px; padding: 10px 12px; }
    .hw-n-form input { height: 30px; font-size: 12.5px; }
    .hw-n-form .btn { min-height: 30px; min-width: 32px; padding: 0 8px; }
    .hw-n-list { gap: 4px; overflow: hidden; }
    .hw-n-list li { padding: 4px 8px; font-size: 12px; }
    .hw-n-list li span { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
    .hw-n-list li:nth-child(n+2) { display: none; }
    .hw-n-del { width: 24px; height: 24px; }
  }
  @container (min-height: 290px) {
    .hw-n-foot { display: flex; }
  }
  @media (max-width: 860px) {
    .hw-n-form input { height: 42px; font-size: 16px; }
    .hw-n-form .btn { min-width: 42px; min-height: 42px; }
    .hw-n-list li { padding: 9px 10px; font-size: 14px; }
    .hw-n-chk { min-width: 30px; min-height: 30px; }
    .hw-n-del { width: 34px; height: 34px; }
  }
</style>
