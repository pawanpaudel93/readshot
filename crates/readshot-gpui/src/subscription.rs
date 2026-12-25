//! Messages the app wants for as long as its state asks for them: timers,
//! and events no widget is responsible for.

use std::any::TypeId;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::time::Duration;

use crate::event::{self, Event};
use crate::{theme, window};

/// Something that happened outside the widgets.
#[derive(Clone, Debug)]
pub(crate) enum HostEvent {
    Input(Event, event::Status, window::Id),
    Closed(window::Id),
    CloseRequested(window::Id),
    ThemeChanged(theme::Mode),
}

/// What a [`Source::Repeat`] waits for each time.
#[derive(Clone, Copy)]
pub(crate) enum Wait {
    Period(Duration),
    Signal(&'static Signal),
}

pub(crate) enum Source<M> {
    Repeat {
        /// The same one in two subscription lists has the same key, so
        /// it goes on instead of starting over.
        key: u64,
        wait: Wait,
        /// Runs on the UI thread; `None` is no message, and costs no
        /// update and no drawing.
        tick: Rc<dyn Fn() -> Option<M>>,
    },
    Listen(Rc<dyn Fn(&HostEvent) -> Option<M>>),
}

/// Tells the app from any thread that something is waiting for it. Raised
/// several times before the app gets to it, it counts once; raised before
/// anyone listens, it is kept.
pub struct Signal(tokio::sync::Notify);

impl Signal {
    #[allow(clippy::new_without_default)]
    pub const fn new() -> Self {
        Self(tokio::sync::Notify::const_new())
    }

    pub fn raise(&self) {
        self.0.notify_one();
    }

    pub(crate) async fn wait(&self) {
        self.0.notified().await;
    }
}

pub struct Subscription<M> {
    pub(crate) sources: Vec<Source<M>>,
}

impl<M: 'static> Subscription<M> {
    pub fn none() -> Self {
        Self {
            sources: Vec::new(),
        }
    }

    pub fn batch(subs: impl IntoIterator<Item = Self>) -> Self {
        Self {
            sources: subs.into_iter().flat_map(|s| s.sources).collect(),
        }
    }

    /// `f` must not capture anything that changes between calls: a timer
    /// is recognized by its period and the closure it is mapped with.
    pub fn map<O: 'static, F: Fn(M) -> O + 'static>(self, f: F) -> Subscription<O> {
        let f = Rc::new(f);
        Subscription {
            sources: self
                .sources
                .into_iter()
                .map(|s| {
                    let f = f.clone();
                    match s {
                        Source::Repeat { key, wait, tick } => {
                            let mut h = std::hash::DefaultHasher::new();
                            (key, TypeId::of::<F>()).hash(&mut h);
                            Source::Repeat {
                                key: h.finish(),
                                wait,
                                tick: Rc::new(move || tick().map(|m| f(m))),
                            }
                        }
                        Source::Listen(listen) => {
                            Source::Listen(Rc::new(move |e| listen(e).map(|m| f(m))))
                        }
                    }
                })
                .collect(),
        }
    }
}

pub(crate) fn listen<M: 'static>(f: impl Fn(&HostEvent) -> Option<M> + 'static) -> Subscription<M> {
    Subscription {
        sources: vec![Source::Listen(Rc::new(f))],
    }
}

/// Every input and window event, with what the widgets made of it.
pub fn listen_with<M: 'static>(
    f: fn(Event, event::Status, window::Id) -> Option<M>,
) -> Subscription<M> {
    listen(move |e| match e {
        HostEvent::Input(event, status, id) => f(event.clone(), *status, *id),
        _ => None,
    })
}

fn repeat<M>(id: impl Hash, wait: Wait, tick: impl Fn() -> Option<M> + 'static) -> Subscription<M> {
    let mut h = std::hash::DefaultHasher::new();
    id.hash(&mut h);
    Subscription {
        sources: vec![Source::Repeat {
            key: h.finish(),
            wait,
            tick: Rc::new(tick),
        }],
    }
}

/// Ticks each `period`, first after one period.
pub fn every(period: Duration) -> Subscription<std::time::Instant> {
    repeat(period, Wait::Period(period), || {
        Some(std::time::Instant::now())
    })
}

/// Asks `ready` each `period` and ticks when it says so: for what can
/// only be polled. Every message has all windows drawn again, so one that
/// finds nothing to do is best not sent. `ready` runs on the UI thread
/// and, as with [`Subscription::map`], must not capture anything that
/// changes.
pub fn poll<F: Fn() -> bool + 'static>(period: Duration, ready: F) -> Subscription<()> {
    let id = (period, TypeId::of::<F>());
    repeat(id, Wait::Period(period), move || ready().then_some(()))
}

/// Ticks once `signal` is raised.
pub fn raised(signal: &'static Signal) -> Subscription<()> {
    let id = std::ptr::from_ref(signal) as usize;
    repeat(id, Wait::Signal(signal), || Some(()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key<M>(s: &Subscription<M>) -> u64 {
        match s.sources[0] {
            Source::Repeat { key, .. } => key,
            Source::Listen(_) => panic!("not a timer"),
        }
    }

    #[test]
    fn a_timer_keeps_its_key_across_rebuilds_and_differs_by_use() {
        let build = || every(Duration::from_millis(50)).map(|_| 1);
        assert_eq!(key(&build()), key(&build()));
        assert_ne!(
            key(&build()),
            key(&every(Duration::from_millis(50)).map(|_| 2))
        );
        assert_ne!(
            key(&every(Duration::from_millis(50))),
            key(&every(Duration::from_millis(60)))
        );
    }

    #[test]
    fn a_poll_with_nothing_to_do_sends_nothing() {
        let ticks = |s: Subscription<u8>| match &s.sources[0] {
            Source::Repeat { tick, .. } => tick(),
            Source::Listen(_) => panic!("not a timer"),
        };
        let period = Duration::from_millis(50);
        assert_eq!(ticks(poll(period, || false).map(|()| 1)), None);
        assert_eq!(ticks(poll(period, || true).map(|()| 1)), Some(1));
        assert_ne!(
            key(&poll(period, || true)),
            key(&poll(period, || false)),
            "another question is another poll"
        );
    }

    #[test]
    fn a_signal_raised_early_or_twice_is_seen_once() {
        use futures::FutureExt;
        static SIGNAL: Signal = Signal::new();
        assert!(SIGNAL.wait().now_or_never().is_none());
        SIGNAL.raise();
        SIGNAL.raise();
        assert!(SIGNAL.wait().now_or_never().is_some());
        assert!(SIGNAL.wait().now_or_never().is_none());
    }
}
