import test from "node:test";
import assert from "node:assert/strict";
import { readMetrics } from "./metrics.js";
import { BUILTIN_TILES, fitTiles, moveTile, placeTiles, readTiles, resizeTile } from "./tiles.js";

const ids = (tiles) => tiles.map((tile) => tile.id);
const row = (...list) => list.map((id) => ({ id, w: 1, h: 1 }));

test("without a saved list the block keeps its six tiles", () => {
  assert.deepEqual(ids(readTiles(undefined)), ids(readMetrics({}, [])));
  assert.deepEqual(BUILTIN_TILES.map((tile) => tile.title), readMetrics({}, []).map((card) => card.label));
  assert.deepEqual(readTiles([]), []);
  assert.deepEqual(readTiles([{ id: "temp", w: 9 }]), [{ id: "temp", w: 3, h: 1 }]);
});

test("standard tiles look as before: one row on a computer, two columns on a phone", () => {
  const tiles = readTiles();
  assert.deepEqual([fitTiles(tiles, 1100, 142).cols, fitTiles(tiles, 1100, 142).rows], [6, 1]);
  assert.deepEqual([fitTiles(tiles, 350, 315).cols, fitTiles(tiles, 350, 315).rows], [2, 3]);
});

test("small tiles fill the holes left by wide ones", () => {
  const plan = placeTiles([{ id: "a", w: 2, h: 1 }, { id: "b", w: 2, h: 1 }, ...row("c", "d")], 3);
  assert.deepEqual(plan.cells.map((cell) => [cell.id, cell.col, cell.row]), [["a", 1, 1], ["b", 1, 2], ["c", 3, 1], ["d", 3, 2]]);
  assert.equal(plan.holes, 0);
});

test("tiles never overlap, whatever their sizes", () => {
  const tiles = [{ id: "a", w: 3, h: 2 }, { id: "b", w: 1, h: 2 }, { id: "c", w: 2, h: 1 }, { id: "d", w: 2, h: 2 }, ...row("e", "f", "g")];
  for (const [width, height] of [[300, 165], [700, 240], [1200, 142], [420, 520], [0, 0]]) {
    const { cells, cols } = fitTiles(tiles, width, height);
    const seen = new Set();
    for (const cell of cells) {
      assert.ok(cell.col + cell.w - 1 <= cols);
      for (let y = 0; y < cell.h; y++) for (let x = 0; x < cell.w; x++) {
        const key = `${cell.col + x}:${cell.row + y}`;
        assert.ok(!seen.has(key), key);
        seen.add(key);
      }
    }
    assert.equal(cells.length, tiles.length);
  }
  assert.deepEqual(fitTiles([], 300, 100).cells, []);
});

test("a tile moves to the place of another one", () => {
  assert.deepEqual(ids(moveTile(row("a", "b", "c"), "a", "c")), ["b", "c", "a"]);
  assert.deepEqual(ids(moveTile(row("a", "b", "c"), "c", "a")), ["c", "a", "b"]);
  const same = row("a", "b");
  assert.equal(moveTile(same, "a", "нет"), same);
});

test("tile size has limits", () => {
  assert.deepEqual(resizeTile(row("a", "b"), "a", 5, 0), [{ id: "a", w: 3, h: 1 }, { id: "b", w: 1, h: 1 }]);
  const same = row("a");
  assert.equal(resizeTile(same, "a", 1, 1), same);
});
