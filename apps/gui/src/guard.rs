//! Worker threads that always answer. A panic in a file's loader or in a
//! pack must not leave the UI waiting for an answer that never comes (a
//! load stuck at the front of the queue blocked every later open; a pack
//! left `arranging` set, which blocks undo and arrange).

use std::any::Any;

/// Runs `f`; a panic in it comes back as `Err` with its message.
pub(crate) fn catch<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).map_err(|p| panic_text(p.as_ref()))
}

/// A panic's message.
pub(crate) fn panic_text(p: &(dyn Any + Send)) -> String {
    p.downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| p.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown error".to_owned())
}

/// Runs its callback when dropped, unless [`Answer::disarm`]ed first: a
/// worker that ends any way but the normal one (a panic unwinding) still
/// answers the UI thread.
pub(crate) struct Answer<F: FnOnce()> {
    f: Option<F>,
}

impl<F: FnOnce()> Answer<F> {
    pub(crate) fn new(f: F) -> Self {
        Self { f: Some(f) }
    }

    /// The work answered on its own: nothing to do when dropped.
    pub(crate) fn disarm(&mut self) {
        self.f = None;
    }
}

impl<F: FnOnce()> Drop for Answer<F> {
    fn drop(&mut self) {
        if let Some(f) = self.f.take() {
            f();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn a_panic_becomes_an_error_and_the_answer_still_comes() {
        assert_eq!(catch(|| 2 + 2), Ok(4));
        let e = catch(|| -> u32 { panic!("bad mesh {}", 7) }).unwrap_err();
        assert_eq!(e, "bad mesh 7");
        assert_eq!(catch(|| -> u32 { std::panic::panic_any(5u8) }).unwrap_err(), "unknown error");
        // Dropped armed (as by an unwinding panic): it answers.
        let answered = Cell::new(0);
        let r = catch(|| {
            let _answer = Answer::new(|| answered.set(answered.get() + 1));
            panic!("in the worker");
        });
        assert!(r.is_err());
        assert_eq!(answered.get(), 1);
        // Disarmed: the worker answered on its own.
        {
            let mut a = Answer::new(|| answered.set(answered.get() + 10));
            a.disarm();
        }
        assert_eq!(answered.get(), 1);
    }
}
