//! Живая страница плагина: плагин на ходу подставляет в свои настройки варианты, подсказки и значения
//! и показывает под ними данные. Рисует всё панель, разметку плагин не присылает.
use super::{Host, Runtime, Setting, valid_id, widget};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::time::Duration;

const MAX_OPTIONS: usize = 500;
/// Больше этого панель за раз не присылает.
pub const REQUEST_MAX: usize = 300 * 1024;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Request {
    /// Что сейчас стоит в полях, даже если человек ещё не сохранил.
    values: Map<String, Value>,
    /// Какое поле только что поменяли.
    changed: String,
    action: String,
    payload: Value,
}

fn text(v: Option<&Value>, max: usize) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.trim().chars().take(max).collect()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Варианты списка: строки, числа или `{value, label}`.
fn options(raw: &Value) -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    raw.as_array().into_iter().flatten()
        .filter_map(|o| {
            let value = text(o.get("value").or(Some(o)), 512)?;
            let label = text(o.get("label"), 120).filter(|l| !l.is_empty()).unwrap_or_else(|| value.clone());
            seen.insert(value.clone()).then(|| json!({"value": value, "label": label}))
        })
        .take(MAX_OPTIONS)
        .collect()
}

/// Оставить только то, что плагин вправе менять в уже объявленных полях.
fn fields(declared: &[Setting], raw: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    for s in declared {
        let Some(given) = raw.get(&s.key).and_then(Value::as_object) else { continue };
        let mut field = Map::new();
        for (key, max) in [("label", 120), ("hint", 400), ("unit", 16)] {
            if let Some(v) = text(given.get(key), max) { field.insert(key.into(), v.into()); }
        }
        for key in ["min", "max", "step"] {
            if let Some(v) = given.get(key).filter(|v| v.is_number()) { field.insert(key.into(), v.clone()); }
        }
        if let Some(hidden) = given.get("hidden").and_then(Value::as_bool) { field.insert("hidden".into(), hidden.into()); }
        if s.kind == "select" && let Some(list) = given.get("options") {
            field.insert("options".into(), options(list).into());
        }
        // Секрет в панель не попадает никогда.
        if s.kind != "password" && let Some(value) = given.get("value").filter(|v| !v.is_null()) {
            // Пустой список в Lua неотличим от пустого объекта.
            let empty = !s.fields.is_empty() && value.as_object().is_some_and(Map::is_empty);
            let value = if empty { json!([]) } else { value.clone() };
            if super::validate_setting_value(&Setting { options: vec![], ..s.clone() }, &value, 0).is_ok() {
                field.insert("value".into(), value);
            }
        }
        if !s.fields.is_empty() && let Some(inner) = given.get("fields") {
            field.insert("fields".into(), fields(&s.fields, inner).into());
        }
        out.insert(s.key.clone(), field.into());
    }
    out
}

fn checked(declared: &[Setting], raw: Value) -> Result<Value, String> {
    if raw.is_null() {
        return Ok(json!({"fields": {}, "blocks": []}));
    }
    let given = fields(declared, &raw["fields"]);
    let mut page = widget::checked_render(raw).map_err(|_| "Страница плагина должна быть таблицей")?;
    page["fields"] = given.into();
    Ok(page)
}

impl Host {
    pub async fn plugin_page(&self, id: &str, request: Request) -> Result<Value, String> {
        let action = !request.action.is_empty();
        if action && !valid_id(&request.action) {
            return Err("Некорректный идентификатор действия".into());
        }
        let (runtime, declared) = {
            let g = self.inner.lock().unwrap();
            let plugin = g.plugins.get(id).ok_or("Плагин не установлен")?;
            if !plugin.manifest.live_page {
                return Err("Плагин не меняет свою страницу".into());
            }
            (plugin.rt.clone().ok_or("Плагин не запущен")?, plugin.manifest.settings.clone())
        };
        let mut values = request.values;
        values.retain(|key, _| declared.iter().any(|s| s.key == *key && s.kind != "password"));
        let mut params = json!({"values": values});
        if action {
            params["action"] = request.action.into();
            params["payload"] = request.payload;
        } else if !request.changed.is_empty() {
            params["changed"] = request.changed.into();
        }
        let method = if action { "panel.page.action" } else { "panel.page.render" };
        let mut raw = match runtime {
            Runtime::Process(p) => p.request(method, params, Duration::from_secs(15)).await?,
            #[cfg(feature = "lua")]
            Runtime::Lua(p) => p.page(method, params).await?,
            _ => return Err("Этот тип плагина не поддерживает живую страницу".into()),
        };
        if !action {
            return checked(&declared, raw);
        }
        let message = text(raw.get("message"), 200).unwrap_or_default();
        let shows = raw.get("blocks").is_some() || raw.get("fields").is_some();
        let page = if shows { checked(&declared, raw.take())? } else { Value::Null };
        Ok(json!({"message": message, "page": page}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_changes_only_declared_fields_and_never_secrets() {
        let declared: Vec<Setting> = serde_json::from_value(json!([
            {"key": "city", "type": "select"},
            {"key": "token", "type": "password"},
            {"key": "volume", "type": "range", "min": 0, "max": 10},
            {"key": "rows", "type": "table", "fields": [{"key": "room", "type": "select"}]},
        ])).unwrap();
        let page = checked(&declared, json!({
            "title": "Города", "html": "<b>",
            "fields": {
                "city": {"options": ["Москва", {"value": 7, "label": "Казань"}, "Москва", {"label": "без значения"}, null], "value": "Москва", "evil": 1},
                "token": {"value": "секрет", "hint": "Где взять"},
                "volume": {"max": 5, "value": "много"},
                "rows": {"value": {}, "fields": {"room": {"options": ["Кухня"]}, "none": {}}},
                "unknown": {"label": "x"},
            },
            "blocks": [{"type": "stat", "value": 3}, {"type": "html"}],
        })).unwrap();
        assert_eq!(page["fields"], json!({
            "city": {"options": [{"value": "Москва", "label": "Москва"}, {"value": "7", "label": "Казань"}], "value": "Москва"},
            "token": {"hint": "Где взять"},
            "volume": {"max": 5},
            "rows": {"value": [], "fields": {"room": {"options": [{"value": "Кухня", "label": "Кухня"}]}}},
        }));
        assert_eq!((page["title"].as_str(), page["blocks"].as_array().unwrap().len()), (Some("Города"), 1));
        assert!(checked(&declared, json!("текст")).is_err());
        assert_eq!(checked(&declared, Value::Null).unwrap()["fields"], json!({}));
        let many: Vec<_> = (0..900).collect();
        assert_eq!(options(&json!(many)).len(), MAX_OPTIONS);
    }
}
