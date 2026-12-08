//! Language of the messages: English, or French with `DEPLOYKIT_LANG=fr`.
use std::sync::OnceLock;

pub fn french() -> bool {
    static FRENCH: OnceLock<bool> = OnceLock::new();
    *FRENCH.get_or_init(|| {
        std::env::var("DEPLOYKIT_LANG")
            .is_ok_and(|lang| lang.trim().to_ascii_lowercase().starts_with("fr"))
    })
}

/// Picks the form of a fixed text for the current language.
pub fn tr(en: &'static str, fr: &'static str) -> &'static str {
    if french() { fr } else { en }
}

/// Formats a message in the current language. Both forms receive the same
/// arguments and can capture the same variables.
macro_rules! msg {
    ($en:literal, $fr:literal $(, $($arg:tt)*)?) => {
        if $crate::lang::french() {
            format!($fr $(, $($arg)*)?)
        } else {
            format!($en $(, $($arg)*)?)
        }
    };
}
pub(crate) use msg;

/// Prints a message in the current language.
macro_rules! say {
    ($($arg:tt)*) => {
        println!("{}", $crate::lang::msg!($($arg)*))
    };
}
pub(crate) use say;

/// Prints a warning in the current language.
macro_rules! warning {
    ($($arg:tt)*) => {
        eprintln!("{}", $crate::lang::msg!($($arg)*))
    };
}
pub(crate) use warning;

/// The prompts show the words of the current language and accept both.
pub fn yes(answer: &str) -> bool {
    matches!(
        answer.trim().to_lowercase().as_str(),
        "y" | "yes" | "o" | "oui"
    )
}
pub fn no(answer: &str) -> bool {
    matches!(answer.trim().to_lowercase().as_str(), "n" | "no" | "non")
}
