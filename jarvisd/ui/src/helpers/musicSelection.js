// Keep the original playlist index even when the library is filtered.
export function librarySelection(source, playlist, track, index) {
  if (playlist && source === "yandex-music") return { action: "playlist", id: playlist, index };
  if (playlist && source === "vkpymusic" && playlist !== "vk-mix") {
    return { action: "playlist", id: playlist, index, expected: track.ID };
  }
  return { action: "id", query: track.ID, title: track.Title || "", author: track.Author || "" };
}

export function searchSelection(items, index, fallbackSource) {
  const track = items[index];
  const source = track.source || fallbackSource;
  const action = { action: "id", source, query: track.ID, title: track.Title || "", author: track.Author || "" };
  if (source === "vkpymusic") {
    // All-service search interleaves providers. Only send the visible VK tail.
    action.next_ids = items.slice(index + 1)
      .filter(row => (row.source || fallbackSource) === source && (!row.kind || row.kind === "track") && row.ID)
      .slice(0, 50).map(row => row.ID);
  }
  return action;
}
