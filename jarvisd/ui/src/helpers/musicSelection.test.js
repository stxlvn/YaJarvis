import { test } from "node:test";
import assert from "node:assert/strict";
import { librarySelection, searchSelection } from "./musicSelection.js";

const vk = "vkpymusic";
const track = { ID: "b", Title: "B" };

test("VK uses the original position, including zero, for liked and saved playlists", () => {
  for (const [id, index] of [["liked", 0], ["vklist:1:2", 16]]) {
    assert.deepEqual(librarySelection(vk, id, track, index), { action: "playlist", id, index, expected: "b" });
  }
  assert.equal(librarySelection(vk, "vk-mix", track, 4).query, "b");
  assert.equal(librarySelection("spotify", "liked", track, 4).action, "id");
  assert.deepEqual(librarySelection("yandex-music", "liked", track, 4), { action: "playlist", id: "liked", index: 4 });
});

test("VK search includes only subsequent tracks from the same source", () => {
  const items = [{ ID: "a" }, track, { ID: "z", source: "spotify" }, { ID: "p", kind: "playlist" }, { ID: "c" }, { ID: "d" }];
  assert.deepEqual(searchSelection(items, 1, vk).next_ids, ["c", "d"]);
  const mixed = items.map(t => ({ source: vk, ...t }));
  assert.deepEqual(searchSelection(mixed, 1, "all").next_ids, ["c", "d"]);
  assert.deepEqual(searchSelection(mixed, 5, "all").next_ids, []);
  assert.equal(searchSelection(mixed, 2, "all").next_ids, undefined);
  assert.equal(searchSelection(Array(100).fill(track), 0, vk).next_ids.length, 50);
});
