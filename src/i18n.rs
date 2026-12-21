//! Langue de l'interface : français si Windows est en français, anglais sinon.
//! `SPATIALHUB_LANG=fr` ou `en` impose la langue (tests, captures).

use std::sync::OnceLock;

static ENGLISH: OnceLock<bool> = OnceLock::new();

/// Vrai si l'interface est en anglais.
pub fn en() -> bool {
    *ENGLISH.get_or_init(detect)
}

fn detect() -> bool {
    if let Ok(v) = std::env::var("SPATIALHUB_LANG") {
        return !v.trim().to_lowercase().starts_with("fr");
    }
    // Langue principale de l'interface Windows (LANG_FRENCH = 0x0c).
    let id = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
    id & 0x3ff != 0x0c
}

/// `tr!("texte français", "English text")` : choisit selon la langue de l'interface.
#[macro_export]
macro_rules! tr {
    ($fr:expr, $en:expr $(,)?) => {
        if $crate::i18n::en() { $en } else { $fr }
    };
}
