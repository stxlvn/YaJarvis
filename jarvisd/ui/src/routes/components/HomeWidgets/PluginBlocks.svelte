<script>
  // Блоки, которые прислал плагин: рисуем сами, готовую разметку он не присылает.
  let { blocks, busy = "", onaction } = $props();
</script>

<div class="pw-blocks">
  {#each blocks as b, idx (idx)}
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
          onchange={() => onaction(b.action, { checked: !b.checked })}>
        <span class="tr"></span>
      </label>
    {:else if b.type === "actions"}
      <div class="pw-acts">
        {#each b.items as actItem, j (j)}
          <button
            type="button"
            class={["btn sm", actItem.primary && "primary", actItem.danger && "ghost danger"]}
            disabled={busy === actItem.action}
            onclick={() => onaction(actItem.action, actItem.payload)}
          >{actItem.label}</button>
        {/each}
      </div>
    {:else if b.type === "text"}
      <p class:muted={b.muted} class="pw-text">{b.text}</p>
    {/if}
  {/each}
</div>

<style>
  .pw-blocks {
    display: flex; flex-direction: column; gap: 10px; flex: 1; min-height: 0; padding-bottom: 12px;
    overflow-y: auto; scrollbar-width: none;
    -webkit-mask-image: linear-gradient(to bottom, #000 calc(100% - 16px), transparent);
    mask-image: linear-gradient(to bottom, #000 calc(100% - 16px), transparent);
  }
  .pw-blocks::-webkit-scrollbar { display: none; }
  .pw-blocks > :global(*) { flex: none; }
  .pw-stat { display: grid; gap: 2px; min-width: 0; }
  .pw-stat b { font-size: clamp(22px, min(12cqi, 15cqh), 48px); line-height: 1.15; font-weight: 800; overflow-wrap: anywhere; }
  .pw-stat.ok b { color: var(--ok); }
  .pw-stat.warn b { color: var(--warn); }
  .pw-stat.bad b { color: var(--bad); }
  .pw-stat.acc b { color: var(--acc-ink); }
  .pw-stat span { font-size: 13.5px; font-weight: 600; }
  .pw-stat small { font-size: 12px; color: var(--fg2); }
  .pw-list { display: grid; grid-template-columns: minmax(0, 1fr); gap: 4px; }
  .pw-row { display: flex; justify-content: space-between; align-items: baseline; gap: 10px; padding: 5px 0; border-bottom: 1px solid var(--soft-line); font-size: 13px; min-width: 0; }
  .pw-row:last-child { border-bottom: 0; }
  .pw-row span { min-width: 0; overflow-wrap: anywhere; }
  .pw-row small { display: block; font-size: 11.5px; color: var(--fg2); }
  .pw-row b { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; flex: none; max-width: 60%; }
  .pw-row b.ok { color: var(--ok); }
  .pw-row b.warn { color: var(--warn); }
  .pw-row b.bad { color: var(--bad); }
  .pw-row b.acc { color: var(--acc-ink); }
  .pw-prog { display: grid; grid-template-columns: minmax(0, 1fr); gap: 4px; }
  .pw-prog-h { display: flex; justify-content: space-between; align-items: baseline; gap: 8px; font-size: 12.5px; min-width: 0; }
  .pw-prog-h span { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .pw-prog-h small { font-size: 12px; color: var(--fg2); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .pw-prog progress.bar { width: 100%; height: 7px; }
  .pw-sw { display: flex; justify-content: space-between; align-items: center; gap: 12px; width: 100%; min-height: 0; font-size: 13.5px; }
  .pw-sw small { display: block; font-size: 11.5px; color: var(--fg2); }
  .pw-acts { display: flex; flex-wrap: wrap; gap: 6px; }
  .pw-acts .btn { flex: 1 1 auto; justify-content: center; }
  .pw-text { margin: 0; font-size: 13px; line-height: 1.5; overflow-wrap: anywhere; }

  /* Низкий виджет: только то, что помещается целиком, без обрезанных строк */
  @container (max-height: 160px) {
    .pw-blocks { gap: 6px; overflow: hidden; padding: 0; mask-image: none; -webkit-mask-image: none; }
    .pw-blocks > :global(:nth-child(n+4)) { display: none; }
    .pw-stat { display: flex; align-items: baseline; gap: 6px; }
    .pw-stat b { font-size: 20px; flex: none; max-width: 70%; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
    .pw-stat span { font-size: 12px; min-width: 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
    .pw-stat small, .pw-row small, .pw-sw small { display: none; }
    .pw-prog { gap: 3px; }
    .pw-list { gap: 0; }
    .pw-row { padding: 2px 0; font-size: 12px; border: 0; }
    .pw-row span { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
    .pw-list:first-child .pw-row:nth-child(n+4), .pw-list:not(:first-child) .pw-row:nth-child(n+2) { display: none; }
    .pw-text { display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 3; line-clamp: 3; overflow: hidden; font-size: 12.5px; line-height: 1.4; }
    .pw-text:not(:first-child) { -webkit-line-clamp: 1; line-clamp: 1; }
  }
  @container (max-height: 127px) {
    .pw-blocks > :global(:nth-child(n+3)) { display: none; }
  }
  @container (min-height: 340px) {
    .pw-blocks { gap: 12px; }
    .pw-stat, .pw-prog, .pw-sw { padding: 11px 14px; border-radius: 12px; background: var(--raise); border: 1px solid var(--soft-line); }
    .pw-list { gap: 8px; }
    .pw-row, .pw-row:last-child { padding: 9px 12px; border-radius: 11px; background: var(--raise); border: 1px solid var(--soft-line); }
  }
</style>
