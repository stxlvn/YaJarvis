//! Плагин начинает разговор сам (#339, #323). Микрофон при этом открывается без слова активации,
//! поэтому кроме права `dialog.start` в манифесте нужно согласие хозяина на странице плагина.
use super::{Host, clip};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

pub const PERMISSION: &str = "dialog.start";
/// Чаще этого один плагин разговор не начинает.
const PAUSE: Duration = Duration::from_secs(60);
static LAST: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(Default::default);

/// С чего плагин начинает разговор.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Opening {
    pub text: String,
    /// Что ассистенту надо знать, чтобы продолжить. Вслух не звучит.
    pub context: String,
    /// Имя или id ассистента; пусто — текущий.
    pub assistant: String,
    /// Разговор уже идёт: сказать в нём, когда станет тихо.
    pub join: bool,
}

impl Opening {
    pub fn parse(text: &str, options: &Value) -> Result<Self, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("Нужна первая фраза".into());
        }
        let word = |key: &str, max| clip(options[key].as_str().unwrap_or("").trim(), max);
        Ok(Self {
            text: clip(text, 600),
            context: word("context", 4000),
            assistant: word("assistant", 80),
            join: options["join"].as_bool().unwrap_or(false),
        })
    }
}

impl Host {
    /// Начать разговор от имени плагина. Ошибка — короткий код, по нему плагин решает, когда повторить.
    pub fn start_dialog(&self, id: &str, opening: Opening) -> Result<(), &'static str> {
        if !self.may_start_dialog(id) {
            return Err("not_allowed");
        }
        let mut last = LAST.lock().unwrap();
        if last.get(id).is_some_and(|at| at.elapsed() < PAUSE) {
            return Err("often");
        }
        (self.hooks.dialog_start)(id, opening)?;
        last.insert(id.into(), Instant::now());
        Ok(())
    }

    fn may_start_dialog(&self, id: &str) -> bool {
        let g = self.inner.lock().unwrap();
        g.state.get(id).is_some_and(|s| s.enabled && s.starts_dialog)
            && g.plugins.get(id).is_some_and(|p| p.manifest.permissions.iter().any(|x| x == PERMISSION))
    }

    pub fn allow_dialog_start(&self, id: &str, allowed: bool) -> Result<(), String> {
        let mut g = self.inner.lock().unwrap();
        let plugin = g.plugins.get(id).ok_or("Плагин удалён")?;
        if allowed && !plugin.manifest.permissions.iter().any(|x| x == PERMISSION) {
            return Err("Плагин не просит этого доступа".into());
        }
        let mut state = g.state.get(id).cloned().unwrap_or_default();
        state.starts_dialog = allowed;
        self.save_voice_access(&mut g, id, state)
    }
}
