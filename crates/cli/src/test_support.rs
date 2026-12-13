//! Test-only helpers shared across the crate's unit tests.

use chaude_core::i18n::{self, Lang};
use std::sync::{Mutex, MutexGuard};

// Serializes every test that changes the process language (i18n::set_current and CHAUDE_LANG). Tests run in
// parallel threads of one binary, so an unguarded switch can leak into another test's output.
static LANG_LOCK: Mutex<()> = Mutex::new(());

// Holds the language lock for the caller's whole test. A poisoned lock (an earlier test panicked) is still usable.
pub fn lang_lock() -> MutexGuard<'static, ()> {
    LANG_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

// Holds the language lock, sets `lang` for the caller's test, and restores the previous language on drop
// (also on panic). Field order matters: `prev` is restored in Drop while `_guard` still holds the lock.
pub struct LangPin {
    prev: Lang,
    _guard: MutexGuard<'static, ()>,
}

pub fn pin_lang(lang: Lang) -> LangPin {
    let guard = lang_lock();
    let prev = i18n::current();
    i18n::set_current(lang);
    LangPin {
        prev,
        _guard: guard,
    }
}

impl Drop for LangPin {
    fn drop(&mut self) {
        i18n::set_current(self.prev);
    }
}
