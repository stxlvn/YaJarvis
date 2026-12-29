// node --test jarvisd/ui/src/helpers/settingsIndex.test.js
import { test } from "node:test";
import assert from "node:assert/strict";
import { findSettings, settingsIndex } from "./settingsIndex.js";

test("настройка находится по подписи и по другим словам", () => {
  assert.equal(findSettings("яркость кольца")[0].label, "Яркость кольца");
  assert.equal(findSettings("яркость кольца")[0].url, "/speaker#light");
  assert.ok(findSettings("бэкап").some((s) => s.label === "Скачать резервную копию"));
  assert.ok(findSettings("плохо слышит").some((s) => s.label === "Общее усиление микрофона"));
});

test("пустой запрос ничего не добавляет, настройки ассистента ведут на его страницу", () => {
  assert.deepEqual(findSettings(""), []);
  assert.deepEqual(findSettings("я"), []);
  assert.equal(findSettings("слова активации", "/profiles/p1").find((s) => s.label === "Слова активации").url, "/profiles/p1");
  assert.ok(findSettings("слова активации").every((s) => s.url.startsWith("/speaker")));
});

test("у каждой настройки есть название раздела, повторов нет", () => {
  const seen = new Set();
  for (const [label, url, keys] of settingsIndex) {
    assert.ok(!seen.has(url + label), label);
    seen.add(url + label);
    // Настройку со страницы внутри раздела поиск не предлагает: ему некуда вести.
    if (keys === null) {
      assert.ok(!findSettings(label, "/profiles/p1").some((s) => s.label === label && s.url === url), label);
      continue;
    }
    const found = findSettings(label, "/profiles/p1").find((s) => s.label === label);
    assert.ok(found?.section, label);
  }
});

test("настройку, которой на этой колонке нет, поиск не предлагает", () => {
  const labels = (has) => findSettings("шифрование dns", "/profiles/p1", has).map((s) => s.label);
  assert.ok(labels({ dns: true, dnsCrypt: true }).includes("Шифрование DNS"));
  assert.ok(!labels({ dns: true, dnsCrypt: false }).includes("Шифрование DNS"));
  // Пока панель не знает, что умеет колонка, ничего не прячем.
  assert.ok(labels(undefined).includes("Шифрование DNS"));
  assert.ok(!findSettings("задняя подсветка", "", { backlight: false }).length);
  assert.equal(findSettings("задняя подсветка", "", { backlight: true })[0].label, "Задняя подсветка");
});
