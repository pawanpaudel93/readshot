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

pub(crate) enum Source<M> {
    Every {
        /// The same timer in two subscription lists has the same key, so
        /// it keeps ticking instead of starting over.
        key: u64,
        period: Duration,
        tick: Rc<dyn Fn() -> M>,
    },
    Listen(Rc<dyn Fn(&HostEvent) -> Option<M>>),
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
                        Source::Every { key, period, tick } => {
                            let mut h = std::hash::DefaultHasher::new();
                            (key, TypeId::of::<F>()).hash(&mut h);
                            Source::Every {
                                key: h.finish(),
                                period,
                                tick: Rc::new(move || f(tick())),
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

/// Ticks each `period`, first after one period.
pub fn every(period: Duration) -> Subscription<std::time::Instant> {
    let mut h = std::hash::DefaultHasher::new();
    period.hash(&mut h);
    Subscription {
        sources: vec![Source::Every {
            key: h.finish(),
            period,
            tick: Rc::new(std::time::Instant::now),
        }],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key<M>(s: &Subscription<M>) -> u64 {
        match s.sources[0] {
            Source::Every { key, .. } => key,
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
}
