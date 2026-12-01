//! The app's messages: what it tells the user, how long it stays, and what
//! it was (Bambu Studio's notification manager, `NotificationManager.cpp`,
//! with the same levels and lifetimes, plus grouping and a history).
//!
//! - Levels look apart and live apart: info and success go after
//!   [`Level::lifetime`] (5 s), a warning after 15 s, an error stays until
//!   it is closed. While the pointer is over the stack, nothing goes.
//! - A notice with a key gathers: the 10th "repaired" model makes one
//!   notice "Repaired 10 models" whose details list them, never ten
//!   sentences glued together. The same text again counts instead of
//!   showing twice.
//! - Separate notices stack, newest on top; past [`MAX_VISIBLE`] the stack
//!   says how many more there are.
//! - Every notice goes to the history when it goes, so closing one is safe:
//!   the bell in the status bar opens it.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// How a notice looks and how long it stays.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Level {
    Info,
    Success,
    Warning,
    Error,
}

impl Level {
    /// How long a notice of this level shows, `None` until it is closed
    /// (Bambu: errors 0 = until closed, short print info 5 s).
    pub(crate) fn lifetime(self) -> Option<Duration> {
        match self {
            Level::Info | Level::Success => Some(Duration::from_secs(5)),
            Level::Warning => Some(Duration::from_secs(15)),
            Level::Error => None,
        }
    }

    /// The level's number in the UI's `NoticeRow`.
    pub(crate) fn index(self) -> i32 {
        self as i32
    }
}

/// How many notices show at once; the stack tells how many more. The
/// phone shows one (a band of the 3D view, beside undo).
pub(crate) const MAX_VISIBLE: usize = 3;
pub(crate) const MAX_VISIBLE_PHONE: usize = 1;
/// How many notices the history keeps.
const HISTORY: usize = 200;

/// One notice.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Notice {
    pub(crate) id: u64,
    pub(crate) level: Level,
    /// Gathers notices of one kind (several models repaired, several
    /// settings not applied); `None`: on its own.
    pub(crate) key: Option<String>,
    /// The title, with `{}` for how many items a gathered notice holds.
    template: String,
    /// A gathered notice's title while it holds one item.
    one: String,
    /// What a gathered notice lists, or the detail lines of one on its own.
    pub(crate) items: Vec<String>,
    /// How many times it came (the same text again).
    pub(crate) count: usize,
    /// Its details shown.
    pub(crate) expanded: bool,
    /// When it goes (`None`: when it is closed).
    deadline: Option<Instant>,
    /// When it first came, for the history.
    pub(crate) at: std::time::SystemTime,
    /// It outlives the project (a send, an update, a preset, a save): a
    /// project opened in place of the plate does not close it.
    pub(crate) lasting: bool,
}

impl Notice {
    /// The title shown.
    pub(crate) fn title(&self) -> String {
        let base = match (&self.key, self.items.len()) {
            (Some(_), 1) if !self.one.is_empty() => self.one.clone(),
            (Some(_), n) => self.template.replacen("{}", &n.to_string(), 1),
            (None, _) => self.template.clone(),
        };
        if self.count > 1 { format!("{base} (×{})", self.count) } else { base }
    }
}

/// The notices showing and the history.
#[derive(Debug, Default)]
pub(crate) struct Notices {
    /// Newest first.
    active: Vec<Notice>,
    /// Newest first.
    history: VecDeque<Notice>,
    next: u64,
    /// The pointer is over the stack since then: nothing goes.
    paused: Option<Instant>,
    /// Notices that came since the history was last looked at.
    pub(crate) unread: usize,
    /// What each kept notice ([`Notices::replace`]) last said.
    said: std::collections::HashMap<String, Content>,
    /// What the user closed (×) of each kept notice: the same again stays
    /// closed, until it says something else or another project comes.
    closed: std::collections::HashMap<String, Content>,
}

/// What a kept notice says: its level, title and details.
type Content = (Level, String, Vec<String>);

impl Notices {
    /// Tells `title` at `level`, with `details` (each a line shown under
    /// it on demand). The same title at the same level, still showing,
    /// counts once more and starts its time again. Returns its id.
    pub(crate) fn push(&mut self, level: Level, title: &str, details: Vec<String>, now: Instant) -> u64 {
        self.push_with(level, title, details, false, now)
    }

    /// [`Notices::push`], `lasting` beyond the project (see [`Notice::lasting`]).
    pub(crate) fn push_with(&mut self, level: Level, title: &str, details: Vec<String>, lasting: bool, now: Instant) -> u64 {
        if let Some(n) = self.active.iter_mut().find(|n| n.key.is_none() && n.level == level && n.template == title) {
            n.count += 1;
            n.deadline = level.lifetime().map(|l| now + l);
            let id = n.id;
            self.raise(id);
            return id;
        }
        self.insert(Notice {
            id: 0,
            level,
            key: None,
            template: title.to_owned(),
            one: String::new(),
            items: details,
            count: 1,
            expanded: false,
            deadline: None,
            at: std::time::SystemTime::now(),
            lasting,
        }, now)
    }

    /// Adds `item` to the notice gathering `key` (one per kind while it
    /// shows), titled `titles.0` while it holds one item, else `titles.1`
    /// with `{}` for how many. The gathered notice takes the higher level of
    /// the two.
    pub(crate) fn gather(&mut self, key: &str, level: Level, titles: (&str, &str), item: String, now: Instant) -> u64 {
        let (one, template) = titles;
        if let Some(n) = self.active.iter_mut().find(|n| n.key.as_deref() == Some(key)) {
            if !n.items.contains(&item) {
                n.items.push(item);
            }
            n.level = n.level.max(level);
            n.template = template.to_owned();
            n.one = one.to_owned();
            n.deadline = n.level.lifetime().map(|l| now + l);
            let id = n.id;
            self.raise(id);
            return id;
        }
        self.insert(Notice {
            id: 0,
            level,
            key: Some(key.to_owned()),
            template: template.to_owned(),
            one: one.to_owned(),
            items: vec![item],
            count: 1,
            expanded: false,
            deadline: None,
            at: std::time::SystemTime::now(),
            lasting: false,
        }, now)
    }

    /// Tells what `key` holds now: the notice of that kind, if one shows,
    /// becomes `title` with `details`; else a new one comes. (A plate's
    /// notes, the sliced file's: one at a time, the latest.) What it said
    /// last, said again, changes nothing. `sticky`: it stays until closed
    /// or forgotten (what still holds, as a plate printing differently).
    pub(crate) fn replace(&mut self, key: &str, level: Level, title: &str, details: Vec<String>, sticky: bool, now: Instant) -> u64 {
        let content: Content = (level, title.to_owned(), details.clone());
        let showing = self.active.iter().find(|n| n.key.as_deref() == Some(key)).map(|n| n.id);
        // The user closed this very thing: it stays closed.
        if self.closed.get(key) == Some(&content) {
            return 0;
        }
        let same = self.said.get(key) == Some(&content);
        // Still showing: nothing new.
        if same && let Some(id) = showing {
            return id;
        }
        // Gone, but still true (a plate with notes shown again): it comes
        // back from the history as it was, not as news.
        if same
            && sticky
            && let Some(k) = self.history.iter().position(|n| n.key.as_deref() == Some(key))
            && let Some(mut n) = self.history.remove(k)
        {
            n.deadline = None;
            let id = n.id;
            self.active.insert(0, n);
            return id;
        }
        self.said.insert(key.to_owned(), content);
        self.closed.remove(key);
        let deadline = if sticky { None } else { level.lifetime().map(|l| now + l) };
        if let Some(n) = self.active.iter_mut().find(|n| n.key.as_deref() == Some(key)) {
            n.level = level;
            n.template = title.replace("{}", "{ }");
            n.one.clear();
            n.items = details;
            n.count = 1;
            n.deadline = deadline;
            let id = n.id;
            self.raise(id);
            return id;
        }
        self.insert(Notice {
            id: 0,
            level,
            key: Some(key.to_owned()),
            // Not a count: no `{}` to fill.
            template: title.replace("{}", "{ }"),
            one: String::new(),
            items: details,
            count: 1,
            expanded: false,
            deadline: None,
            at: std::time::SystemTime::now(),
            lasting: false,
        }, now);
        if sticky && let Some(n) = self.active.first_mut() {
            n.deadline = None;
        }
        self.active.first().map_or(0, |n| n.id)
    }

    fn insert(&mut self, mut n: Notice, now: Instant) -> u64 {
        self.next += 1;
        n.id = self.next;
        n.deadline = n.level.lifetime().map(|l| now + l);
        self.unread += 1;
        let id = n.id;
        self.active.insert(0, n);
        id
    }

    fn raise(&mut self, id: u64) {
        if let Some(k) = self.active.iter().position(|n| n.id == id) {
            let n = self.active.remove(k);
            self.active.insert(0, n);
        }
    }

    /// The user closes notice `id` (×): into the history; a kept notice
    /// saying the same again stays closed.
    pub(crate) fn close(&mut self, id: u64) -> bool {
        if let Some(n) = self.active.iter().find(|n| n.id == id)
            && let Some(key) = n.key.clone()
            && let Some(content) = self.said.get(&key).cloned()
        {
            self.closed.insert(key, content);
        }
        self.dismiss(id)
    }

    /// Closes notice `id` (into the history).
    pub(crate) fn dismiss(&mut self, id: u64) -> bool {
        let Some(k) = self.active.iter().position(|n| n.id == id) else { return false };
        let n = self.active.remove(k);
        self.remember(n);
        true
    }

    /// Closes every notice of `key` (what it told no longer holds, for now:
    /// told again as it was, a sticky one comes back as it was).
    pub(crate) fn dismiss_key(&mut self, key: &str) -> bool {
        let ids: Vec<u64> = self.active.iter().filter(|n| n.key.as_deref() == Some(key)).map(|n| n.id).collect();
        let mut any = false;
        for id in ids {
            any |= self.dismiss(id);
        }
        any
    }

    /// Closes every notice of the project showing (those not
    /// [`Notice::lasting`]): another project takes the plate.
    pub(crate) fn dismiss_project(&mut self) {
        let (lasting, gone): (Vec<Notice>, Vec<Notice>) = std::mem::take(&mut self.active).into_iter().partition(|n| n.lasting);
        self.active = lasting;
        for n in gone {
            self.remember(n);
        }
        self.said.clear();
        self.closed.clear();
    }

    /// Whether the pointer is held over the stack.
    #[cfg(test)]
    pub(crate) fn paused(&self) -> bool {
        self.paused.is_some()
    }

    /// Shows or hides notice `id`'s details.
    pub(crate) fn toggle(&mut self, id: u64) {
        if let Some(n) = self.active.iter_mut().find(|n| n.id == id) {
            n.expanded = !n.expanded;
        }
    }

    fn remember(&mut self, mut n: Notice) {
        n.expanded = false;
        self.history.push_front(n);
        self.history.truncate(HISTORY);
    }

    /// The pointer came over the stack (`true`) or left it: while it is
    /// there, nothing goes; when it leaves, every notice's time left is what
    /// it was when it came.
    pub(crate) fn hover(&mut self, on: bool, now: Instant) {
        match (on, self.paused) {
            (true, None) => self.paused = Some(now),
            (false, Some(since)) => {
                let held = now.saturating_duration_since(since);
                for n in &mut self.active {
                    if let Some(d) = &mut n.deadline {
                        *d += held;
                    }
                }
                self.paused = None;
            }
            _ => {}
        }
    }

    /// Closes the notices whose time is up (none while paused, and none
    /// expanded: the user is reading it). Whether any went.
    pub(crate) fn tick(&mut self, now: Instant) -> bool {
        if self.paused.is_some() {
            return false;
        }
        let gone: Vec<u64> = self.active.iter().filter(|n| !n.expanded && n.deadline.is_some_and(|d| d <= now)).map(|n| n.id).collect();
        for &id in &gone {
            self.dismiss(id);
        }
        !gone.is_empty()
    }

    /// Whether a notice still has to go on its own.
    pub(crate) fn timed(&self) -> bool {
        self.active.iter().any(|n| n.deadline.is_some())
    }

    /// The notices to show (newest first) and how many more there are.
    pub(crate) fn visible(&self) -> (&[Notice], usize) {
        self.visible_at_most(MAX_VISIBLE)
    }

    /// [`Self::visible`], `max` at most.
    pub(crate) fn visible_at_most(&self, max: usize) -> (&[Notice], usize) {
        let n = self.active.len().min(max);
        (&self.active[..n], self.active.len() - n)
    }

    /// Every notice showing, newest first.
    #[cfg(test)]
    pub(crate) fn active(&self) -> &[Notice] {
        &self.active
    }

    /// What was told, newest first: the notices showing, then those gone.
    pub(crate) fn history(&self) -> impl Iterator<Item = &Notice> {
        self.active.iter().chain(self.history.iter())
    }

    pub(crate) fn clear_history(&mut self) {
        self.history.clear();
        self.unread = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_of_a_kind_make_one_notice_that_lists_them() {
        let mut n = Notices::default();
        let t = Instant::now();
        for k in 0..10 {
            n.gather("repaired", Level::Warning, ("Repaired 1 model", "Repaired {} models"), format!("obj_{k}"), t);
            if k == 0 {
                assert_eq!(n.visible().0[0].title(), "Repaired 1 model");
            }
        }
        let (shown, more) = n.visible();
        assert_eq!((shown.len(), more), (1, 0));
        assert_eq!(shown[0].title(), "Repaired 10 models");
        assert_eq!(shown[0].items.len(), 10);
        // The same item again is not listed twice; another kind is its own.
        n.gather("repaired", Level::Warning, ("Repaired 1 model", "Repaired {} models"), "obj_3".into(), t);
        n.gather("no-room", Level::Warning, ("1 object did not fit", "{} objects did not fit"), "a".into(), t);
        assert_eq!(n.visible().0.len(), 2);
        assert_eq!(n.visible().0[1].items.len(), 10);
        // The same text again counts.
        n.push(Level::Info, "Saved", Vec::new(), t);
        n.push(Level::Info, "Saved", Vec::new(), t);
        assert_eq!(n.visible().0[0].title(), "Saved (×2)");
    }

    #[test]
    fn levels_live_apart_and_hovering_holds_them() {
        let mut n = Notices::default();
        let t = Instant::now();
        let info = n.push(Level::Info, "Saved", Vec::new(), t);
        let warn = n.push(Level::Warning, "Not applied", Vec::new(), t);
        let err = n.push(Level::Error, "Could not send", Vec::new(), t);
        let s = Duration::from_secs;
        assert!(!n.tick(t + s(4)));
        // Over the stack from 4 s to 30 s: nothing goes meanwhile.
        n.hover(true, t + s(4));
        assert!(!n.tick(t + s(29)));
        n.hover(false, t + s(30));
        // The info had 1 s left when the pointer came: it goes at 31 s.
        assert!(!n.tick(t + s(30) + Duration::from_millis(900)));
        assert!(n.tick(t + s(31)));
        let ids: Vec<u64> = n.active().iter().map(|x| x.id).collect();
        assert_eq!(ids, vec![err, warn]);
        // The warning had 11 s left: 41 s.
        assert!(n.tick(t + s(41)));
        // The error stays until it is closed.
        assert!(!n.tick(t + s(3600)));
        assert!(n.dismiss(err));
        assert!(n.active().is_empty());
        // Everything is in the history, newest first.
        let titles: Vec<String> = n.history().map(Notice::title).collect();
        assert_eq!(titles, vec!["Could not send", "Not applied", "Saved"]);
        assert_eq!(n.history().next().map(|x| x.id), Some(err));
        let _ = info;
    }

    #[test]
    fn an_expanded_notice_waits_and_the_stack_shows_how_many_more() {
        let mut n = Notices::default();
        let t = Instant::now();
        let first = n.push(Level::Info, "a", vec!["detail".into()], t);
        n.toggle(first);
        assert!(!n.tick(t + Duration::from_secs(60)), "read while open");
        for k in 0..4 {
            n.push(Level::Warning, &format!("w{k}"), Vec::new(), t);
        }
        let (shown, more) = n.visible();
        assert_eq!(shown.len(), MAX_VISIBLE);
        assert_eq!(more, 2);
        // The phone: the newest alone, the rest counted.
        assert_eq!(n.visible_at_most(MAX_VISIBLE_PHONE).0.len(), 1);
        assert_eq!(n.visible_at_most(MAX_VISIBLE_PHONE).1, 4);
        assert_eq!(shown[0].title(), "w3", "newest on top");
        // A gathered warning raises its level with what it gathers.
        n.gather("k", Level::Info, ("1 thing", "{} things"), "x".into(), t);
        n.gather("k", Level::Error, ("1 thing", "{} things"), "y".into(), t);
        assert_eq!(n.visible().0[0].level, Level::Error);
        assert!(n.dismiss_key("k"));
        assert_eq!(n.unread, 6);
        // A kept notice is replaced, not stacked.
        n.replace("plate", Level::Warning, "2 notes", vec!["a".into(), "b".into()], false, t);
        n.replace("plate", Level::Warning, "1 note", vec!["c".into()], false, t);
        let plate: Vec<&Notice> = n.active().iter().filter(|x| x.key.as_deref() == Some("plate")).collect();
        assert_eq!(plate.len(), 1);
        assert_eq!((plate[0].title(), plate[0].items.clone()), ("1 note".to_owned(), vec!["c".to_owned()]));
    }

    /// A plate's notes told again (each edit slices it again) change
    /// nothing: no unread, no history, and once closed they stay closed;
    /// sticky, they never go on their own. Forgotten (the plate prints as
    /// set), they are news when they come back.
    #[test]
    fn a_kept_notice_said_again_is_not_news() {
        let mut n = Notices::default();
        let t = Instant::now();
        let id = n.replace("plate-told", Level::Warning, "Ironing is not applied", Vec::new(), true, t);
        assert_eq!(n.unread, 1);
        for k in 0..50 {
            assert_eq!(n.replace("plate-told", Level::Warning, "Ironing is not applied", Vec::new(), true, t + Duration::from_secs(k)), id);
        }
        assert_eq!(n.unread, 1);
        assert_eq!(n.history().count(), 1);
        assert!(!n.tick(t + Duration::from_secs(3600)), "sticky");
        // Another plate with no notes, then this one again: it comes back as
        // it was, no unread, one history entry (every switch added one).
        for _ in 0..5 {
            n.dismiss_key("plate-told");
            assert!(n.visible().0.is_empty());
            assert_eq!(n.replace("plate-told", Level::Warning, "Ironing is not applied", Vec::new(), true, t), id);
        }
        assert_eq!(n.unread, 1);
        assert_eq!(n.history().count(), 1);
        // Closed by the user: the same stays closed, something else is news.
        n.close(id);
        n.replace("plate-told", Level::Warning, "Ironing is not applied", Vec::new(), true, t);
        assert!(n.visible().0.is_empty(), "closed stays closed");
        n.replace("plate-told", Level::Warning, "Fuzzy skin is not applied", Vec::new(), true, t);
        assert_eq!(n.visible().0.len(), 1);
        assert_eq!(n.unread, 2);
    }

    /// A timed kept notice (a profile switched) that has gone says the
    /// same again later: shown again (it was suppressed for good).
    #[test]
    fn a_timed_kept_notice_comes_again_once_gone() {
        let mut n = Notices::default();
        let t = Instant::now();
        n.replace("profiles", Level::Info, "For A1: PLA", Vec::new(), false, t);
        // Repeated while showing: nothing new.
        n.replace("profiles", Level::Info, "For A1: PLA", Vec::new(), false, t);
        assert_eq!(n.unread, 1);
        assert!(n.tick(t + Duration::from_secs(6)));
        n.replace("profiles", Level::Info, "For A1: PLA", Vec::new(), false, t + Duration::from_secs(60));
        assert_eq!(n.visible().0.len(), 1);
        assert_eq!(n.unread, 2);
    }

    /// Another project closes the old one's notices, not a failed send's.
    #[test]
    fn a_new_project_keeps_what_outlives_the_old_one() {
        let mut n = Notices::default();
        let t = Instant::now();
        n.push(Level::Warning, "3 objects did not fit", Vec::new(), t);
        n.push_with(Level::Error, "Could not send", Vec::new(), true, t);
        n.dismiss_project();
        let left: Vec<String> = n.visible().0.iter().map(Notice::title).collect();
        assert_eq!(left, vec!["Could not send"]);
        assert_eq!(n.history().count(), 2);
    }

    /// The pointer over the stack when its last notice is closed (×): the
    /// stack goes, no hover-exit ever comes, and the app lets go of the
    /// hold when the stack is gone or built again (`refresh_notices`): a
    /// later info notice still goes on its own.
    #[test]
    fn closing_the_last_notice_under_the_pointer_lets_time_run_again() {
        let mut n = Notices::default();
        let t = Instant::now();
        let id = n.push(Level::Info, "Saved", Vec::new(), t);
        n.hover(true, t);
        n.close(id);
        assert!(n.paused());
        // What refresh_notices does with an empty or rebuilt stack.
        n.hover(false, t + Duration::from_secs(1));
        assert!(!n.paused());
        n.push(Level::Info, "Saved again", Vec::new(), t + Duration::from_secs(2));
        assert!(n.tick(t + Duration::from_secs(8)), "it goes after its 5 s");
    }
}
