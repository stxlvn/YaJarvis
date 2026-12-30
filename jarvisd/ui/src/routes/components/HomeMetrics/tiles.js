// Плитки «Метрик колонки»: свой набор, порядок и размер. Число колонок подбирается под размер виджета.
export const MAX_TILE_W = 3;
export const MAX_TILE_H = 2;
export const MAX_TILES = 24;
export const BUILTIN_TILES = [
  { id: "temp", title: "Температура" },
  { id: "mem", title: "Память" },
  { id: "disk", title: "Хранилище" },
  { id: "cpu", title: "Процессор" },
  { id: "jarvis", title: "Джарвис" },
  { id: "wifi", title: "Wi-Fi" },
];

const clamp = (value, min, max) => Math.max(min, Math.min(max, value));

/** Сохранённые плитки или стандартные шесть. Пустой список — тоже выбор: все плитки убраны. */
export function readTiles(saved) {
  if (!Array.isArray(saved)) return BUILTIN_TILES.map(({ id }) => ({ id, w: 1, h: 1 }));
  return saved.map(({ id, w, h }) => ({ id, w: clamp(Number(w) || 1, 1, MAX_TILE_W), h: clamp(Number(h) || 1, 1, MAX_TILE_H) }));
}

/** Каждая плитка встаёт на первое свободное место, поэтому дыры после широких заполняют следующие. */
export function placeTiles(tiles, cols) {
  const taken = new Set();
  const free = (col, row, w, h) => {
    for (let y = row; y < row + h; y++) for (let x = col; x < col + w; x++) if (taken.has(y * 100 + x)) return false;
    return true;
  };
  let rows = 1;
  const cells = tiles.map((tile) => {
    const w = Math.min(tile.w, cols);
    for (let row = 1; ; row++) {
      for (let col = 1; col <= cols - w + 1; col++) {
        if (!free(col, row, w, tile.h)) continue;
        for (let y = row; y < row + tile.h; y++) for (let x = col; x < col + w; x++) taken.add(y * 100 + x);
        rows = Math.max(rows, row + tile.h - 1);
        return { ...tile, w, col, row };
      }
    }
  });
  return { cols, rows, cells, holes: cols * rows - taken.size };
}

/** Раскладка, при которой плитки крупнее, а пустых мест меньше. */
export function fitTiles(tiles, width, height, gap = 10) {
  const widest = Math.max(1, ...tiles.map((tile) => tile.w));
  const most = clamp(tiles.reduce((sum, tile) => sum + tile.w, 0), widest, 12);
  let best = null;
  for (let cols = widest; cols <= most; cols++) {
    const plan = placeTiles(tiles, cols);
    const cellW = (width - gap * (cols - 1)) / cols;
    const cellH = (height - gap * (plan.rows - 1)) / plan.rows;
    // Плитка хорошо читается, когда она в полтора раза шире своей высоты.
    const score = Math.min(cellW / 1.5, cellH) * (1 - plan.holes / (plan.cols * plan.rows) / 2);
    if (!best || score > best.score) best = { ...plan, score };
  }
  return best || { cols: 1, rows: 1, cells: [], holes: 0 };
}

export function moveTile(tiles, id, targetId) {
  const from = tiles.findIndex((tile) => tile.id === id);
  const to = tiles.findIndex((tile) => tile.id === targetId);
  if (from < 0 || to < 0 || from === to) return tiles;
  const next = [...tiles];
  next.splice(to, 0, ...next.splice(from, 1));
  return next;
}

export function resizeTile(tiles, id, w, h) {
  const size = { w: clamp(w, 1, MAX_TILE_W), h: clamp(h, 1, MAX_TILE_H) };
  const now = tiles.find((tile) => tile.id === id);
  if (!now || now.w === size.w && now.h === size.h) return tiles;
  return tiles.map((tile) => (tile.id === id ? { ...tile, ...size } : tile));
}
