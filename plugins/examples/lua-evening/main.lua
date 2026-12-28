-- Колонка сама начинает разговор. Хозяин разрешает это на странице плагина:
-- «Может начинать разговор».
if not (jarvis.dialog and jarvis.dialog.start) then
  error("Нужна версия YaJarvis, где плагин может начать разговор")
end

local MINUTE = 60 * 1000
local questions = {
  "Добрый вечер! Как прошёл твой день?",
  "Привет! Что сегодня было самым интересным?",
  "Вечер добрый! Расскажешь, что сегодня удалось?",
}
local timer

-- Ближайший раз, когда наступит нужный час по местному времени.
local function next_time()
  local now = jarvis.date()
  local at = jarvis.time({ year = now.year, month = now.month, day = now.day, hour = jarvis.settings.hour })
  if at <= jarvis.now() then
    at = jarvis.time({ year = now.year, month = now.month, day = now.day + 1, hour = jarvis.settings.hour })
  end
  return at
end

local ask

local function plan(ms)
  if timer then jarvis.timers.cancel(timer) end
  timer = jarvis.timers.after(ms, ask)
end

ask = function()
  local ok, reason = jarvis.dialog.start(questions[jarvis.random(1, #questions)], {
    context = "Прошлый раз спрашивали: " .. (jarvis.store.get("last") or "ещё ни разу"),
  })
  if ok then
    jarvis.store.set("last", jarvis.date().iso)
    jarvis.status("Спросил сегодня")
  elseif reason == "busy" and jarvis.date().hour == jarvis.settings.hour then
    -- Идёт другой разговор: попробуем через пять минут, но не позже этого часа.
    return plan(5 * MINUTE)
  elseif reason == "not_allowed" then
    jarvis.status("Разрешите плагину начинать разговор на его странице")
  end
  plan(next_time() - jarvis.now())
end

local function schedule()
  plan(next_time() - jarvis.now())
  jarvis.status("Спрошу в " .. string.format("%02d:00", jarvis.settings.hour))
end

return {
  init = schedule,
  configure = schedule,
  command = function(text)
    if text == "спроси как прошел день" then
      -- Команда сама идёт внутри разговора, поэтому начинаем чуть позже, когда он закончится.
      plan(3000)
      return "Хорошо."
    end
  end,
}
