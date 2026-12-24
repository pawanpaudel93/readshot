//! Work the app asks for from its update function: futures and streams
//! that end in messages, and requests to the window system.

use std::future::Future;

use futures::channel::oneshot;
use futures::stream::{self, BoxStream, Stream, StreamExt};
use futures::FutureExt;

use crate::host::HostRequest;

pub(crate) enum Action<T> {
    Output(T),
    /// Runs on the UI thread.
    Host(HostRequest),
}

/// Zero or more values of `T` still to come. Nothing runs until the task
/// is returned from the update function.
#[must_use = "a task does nothing until it is returned from update"]
pub struct Task<T> {
    stream: Option<BoxStream<'static, Action<T>>>,
    units: usize,
}

impl<T> Task<T> {
    pub fn none() -> Self {
        Self {
            stream: None,
            units: 0,
        }
    }

    /// How many separate pieces of work this is; 0 for [`Task::none`].
    pub fn units(&self) -> usize {
        self.units
    }

    pub(crate) fn into_stream(self) -> Option<BoxStream<'static, Action<T>>> {
        self.stream
    }
}

impl<T: Send + 'static> Task<T> {
    fn from_actions(s: impl Stream<Item = Action<T>> + Send + 'static) -> Self {
        Self {
            stream: Some(s.boxed()),
            units: 1,
        }
    }

    pub fn done(value: T) -> Self {
        Self::future(std::future::ready(value))
    }

    pub fn future(f: impl Future<Output = T> + Send + 'static) -> Self {
        Self::stream(stream::once(f))
    }

    pub fn stream(s: impl Stream<Item = T> + Send + 'static) -> Self {
        Self::from_actions(s.map(Action::Output))
    }

    pub fn perform<A: Send + 'static>(
        f: impl Future<Output = A> + Send + 'static,
        to_message: impl FnOnce(A) -> T + Send + 'static,
    ) -> Self {
        Self::future(f.map(to_message))
    }

    pub fn batch(tasks: impl IntoIterator<Item = Self>) -> Self {
        let mut units = 0;
        let mut all = stream::SelectAll::new();
        for t in tasks {
            units += t.units;
            all.extend(t.stream);
        }
        match all.len() {
            0 => Self::none(),
            1 => Self {
                stream: all.into_iter().next(),
                units,
            },
            _ => Self {
                stream: Some(all.boxed()),
                units,
            },
        }
    }

    pub fn map<O: Send + 'static>(self, mut f: impl FnMut(T) -> O + Send + 'static) -> Task<O> {
        self.then(move |v| Task::done(f(v)))
    }

    /// Runs the task `f` makes of each value.
    pub fn then<O: Send + 'static>(
        self,
        mut f: impl FnMut(T) -> Task<O> + Send + 'static,
    ) -> Task<O> {
        Task {
            stream: self.stream.map(|s| {
                s.flat_map(move |a| match a {
                    Action::Output(v) => f(v).stream.unwrap_or_else(|| stream::empty().boxed()),
                    Action::Host(r) => stream::once(async move { Action::Host(r) }).boxed(),
                })
                .boxed()
            }),
            units: self.units,
        }
    }

    /// Runs `next` once this task is finished.
    pub fn chain(self, next: Self) -> Self {
        match (self.stream, next.stream) {
            (None, s) | (s, None) => Self {
                stream: s,
                units: self.units + next.units,
            },
            (Some(a), Some(b)) => Self {
                stream: Some(a.chain(b).boxed()),
                units: self.units + next.units,
            },
        }
    }

    /// Every value at once, when the task is finished.
    pub fn collect(self) -> Task<Vec<T>> {
        let Some(s) = self.stream else {
            return Task::done(Vec::new());
        };
        let all = stream::unfold(Some((s, Vec::new())), |state| async move {
            let (mut s, mut values) = state?;
            loop {
                match s.next().await {
                    Some(Action::Output(v)) => values.push(v),
                    Some(Action::Host(r)) => return Some((Action::Host(r), Some((s, values)))),
                    None => return Some((Action::Output(values), None)),
                }
            }
        });
        Task {
            stream: Some(all.boxed()),
            units: self.units,
        }
    }

    /// Runs the task and drops its values.
    pub fn discard<O: Send + 'static>(self) -> Task<O> {
        self.then(|_| Task::none())
    }
}

impl<T: Send + 'static> Task<Option<T>> {
    pub fn and_then<O: Send + 'static>(
        self,
        mut f: impl FnMut(T) -> Task<O> + Send + 'static,
    ) -> Task<O> {
        self.then(move |v| v.map_or_else(Task::none, &mut f))
    }
}

/// A request that yields nothing.
pub(crate) fn request<T: Send + 'static>(r: HostRequest) -> Task<T> {
    Task::from_actions(stream::once(async move { Action::Host(r) }))
}

/// A request that answers through a channel; no answer, no value.
pub(crate) fn ask<T: Send + 'static>(
    make: impl FnOnce(oneshot::Sender<T>) -> HostRequest,
) -> Task<T> {
    let (tx, rx) = oneshot::channel();
    let r = make(tx);
    Task::from_actions(
        stream::once(async move { Action::Host(r) })
            .chain(stream::once(rx).filter_map(|v| async move { v.ok().map(Action::Output) })),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::executor::block_on;

    fn values<T: Send + 'static>(t: Task<T>) -> Vec<T> {
        t.into_stream().map_or_else(Vec::new, |s| {
            block_on(
                s.filter_map(|a| async {
                    match a {
                        Action::Output(v) => Some(v),
                        Action::Host(_) => None,
                    }
                })
                .collect(),
            )
        })
    }

    #[test]
    fn chain_keeps_the_order_and_collect_gathers_it() {
        let t = Task::done(1).chain(Task::done(2)).chain(Task::none());
        assert_eq!(values(t.collect()), vec![vec![1, 2]]);
        assert_eq!(values(Task::<u8>::none().collect()), vec![Vec::<u8>::new()]);
    }

    #[test]
    fn units_count_the_work_in_a_batch() {
        assert_eq!(Task::<()>::none().units(), 0);
        let t = Task::batch([Task::done(1), Task::none(), Task::done(2)]);
        assert_eq!(t.units(), 2);
        assert_eq!(values(t.map(|v| v * 10)).len(), 2);
    }

    #[test]
    fn and_then_stops_at_none() {
        assert_eq!(
            values(Task::done(Some(3)).and_then(|v| Task::done(v + 1))),
            vec![4]
        );
        assert!(values(Task::done(None::<u8>).and_then(Task::done)).is_empty());
    }
}
