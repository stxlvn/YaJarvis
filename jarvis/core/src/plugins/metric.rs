//! Плитки плагинов в «Метриках колонки» на главной.
//! Плагин объявляет их в `plugin.json` (`metrics: [...]`) и отвечает на `panel.metric.render`.
use super::{Host, Runtime, valid_id, widget};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;

const MAX_METRICS: usize = 8;
const MAX_POINTS: usize = 60;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct MetricSpec {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub refresh_s: u32,
}

impl Default for MetricSpec {
    fn default() -> Self {
        Self { id: String::new(), title: String::new(), description: String::new(), refresh_s: 60 }
    }
}

pub(super) fn validate(metrics: &[MetricSpec]) -> Result<(), String> {
    if metrics.len() > MAX_METRICS {
        return Err(format!("Слишком много плиток в плагине (максимум {MAX_METRICS})"));
    }
    for (i, m) in metrics.iter().enumerate() {
        if !valid_id(&m.id) {
            return Err(format!("Некорректный id плитки «{}»", m.id));
        }
        if m.title.trim().is_empty() || m.title.chars().count() > 40 {
            return Err(format!("У плитки «{}» нужен title до 40 символов", m.id));
        }
        if m.description.chars().count() > 200 {
            return Err(format!("Слишком длинное description у плитки «{}»", m.id));
        }
        if metrics[..i].iter().any(|other| other.id == m.id) {
            return Err(format!("Повторяющийся id плитки «{}»", m.id));
        }
    }
    Ok(())
}

/// Оставляет в ответе плагина только то, что рисует панель: значение, единицу, предел, цвет и график.
fn checked(raw: &Value) -> Result<Value, String> {
    if !raw.is_object() {
        return Err("Плитка должна вернуть таблицу с полем value".into());
    }
    let text = |key: &str, max: usize| raw[key].as_str().map(|s| s.trim().chars().take(max).collect::<String>()).unwrap_or_default();
    let value = match &raw["value"] {
        Value::Number(n) => json!(n),
        Value::String(_) => match text("value", 24) {
            s if s.is_empty() => Value::Null,
            s => json!(s),
        },
        _ => Value::Null,
    };
    let series: Vec<f64> = raw["series"].as_array().into_iter().flatten().filter_map(Value::as_f64).collect();
    Ok(json!({
        "value": value,
        "unit": text("unit", 12),
        "total": raw["total"].as_f64().map(|_| raw["total"].clone()),
        "tone": widget::valid_tone(raw["tone"].as_str().unwrap_or("")),
        "series": &series[series.len().saturating_sub(MAX_POINTS)..],
    }))
}

impl Host {
    /// Плитки включённых и запущенных плагинов.
    pub fn list_metrics(&self) -> Vec<Value> {
        let g = self.inner.lock().unwrap();
        let mut out = Vec::new();
        for (pid, plugin) in &g.plugins {
            if !g.state.get(pid).is_some_and(|s| s.enabled) || plugin.rt.is_none() {
                continue;
            }
            for m in &plugin.manifest.metrics {
                out.push(json!({
                    "id": format!("plugin:{pid}:{}", m.id),
                    "plugin_id": pid,
                    "plugin_name": plugin.manifest.name,
                    "metric_id": m.id,
                    "title": m.title,
                    "description": m.description,
                    "refresh_s": m.refresh_s,
                }));
            }
        }
        out
    }

    pub async fn render_metric(&self, plugin_id: &str, metric_id: &str) -> Result<Value, String> {
        let (runtime, refresh_s) = self.running_part(plugin_id, |m| {
            m.metrics.iter().find(|x| x.id == metric_id).map(|x| x.refresh_s).ok_or("Плитка не объявлена плагином")
        })?;
        let key = (plugin_id.to_string(), format!("metric:{metric_id}"));
        if let Some(hit) = widget::cached(&key, refresh_s) {
            return Ok(hit);
        }
        let req = json!({ "id": metric_id });
        let raw = match runtime {
            Runtime::Process(p) => p.request("panel.metric.render", req, Duration::from_secs(10)).await?,
            #[cfg(feature = "lua")]
            Runtime::Lua(p) => p.metric_render(req).await?,
            _ => return Err("Этот тип плагина не поддерживает плитки".into()),
        };
        let view = checked(&raw)?;
        widget::remember(key, &view);
        Ok(view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metric_specs_are_checked() {
        let spec = |id: &str, title: &str| MetricSpec { id: id.into(), title: title.into(), ..Default::default() };
        assert!(validate(&[spec("power", "Мощность"), spec("door", "Дверь")]).is_ok());
        assert!(validate(&[spec("BAD ID", "Мощность")]).is_err());
        assert!(validate(&[spec("power", " ")]).is_err());
        assert!(validate(&[spec("power", "Мощность"), spec("power", "Ещё раз")]).is_err());
        assert!(validate(&vec![spec("power", "Мощность"); MAX_METRICS + 1]).is_err());
        let short: MetricSpec = serde_json::from_value(json!({ "id": "power", "title": "Мощность" })).unwrap();
        assert_eq!(short.refresh_s, 60);
    }

    #[test]
    fn only_known_fields_reach_the_panel() {
        let view = checked(&json!({
            "value": 21.5, "unit": "°C", "total": 40, "tone": "warn", "html": "<b>", "series": (0..100).collect::<Vec<_>>(),
        }))
        .unwrap();
        assert_eq!((&view["value"], &view["unit"], &view["total"], &view["tone"]), (&json!(21.5), &json!("°C"), &json!(40), &json!("warn")));
        assert_eq!((view["series"].as_array().unwrap().len(), &view["series"][59]), (MAX_POINTS, &json!(99.0)));
        assert!(view.get("html").is_none());

        // Нет данных — это прочерк, а не ноль и не ошибка.
        let empty = checked(&json!({ "value": " ", "tone": "red", "total": "много" })).unwrap();
        assert_eq!((&empty["value"], &empty["tone"], &empty["total"]), (&Value::Null, &json!(""), &Value::Null));
        assert_eq!(checked(&json!({ "value": "Закрыта" })).unwrap()["value"], "Закрыта");
        assert!(checked(&json!("21")).is_err());
    }
}
