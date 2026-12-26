use core::{
    mem,
    pin::Pin,
    task::{Context, Poll},
};

pub enum AsyncMethod<F: Future, const LIKELY_SYNC: bool = false> {
    Direct(F::Output),
    Deferred(F),
    Finished,
}

impl<F, const LIKELY_SYNC: bool> Future for AsyncMethod<F, LIKELY_SYNC>
where
    F: Future,
    F::Output: Unpin,
{
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        // Safety: we only ever move F::Output out of Self::Direct
        // so pinned data (F) is not moved
        let this = unsafe { self.get_unchecked_mut() };

        match this {
            Self::Direct(_) => {
                let ret = match mem::replace(this, Self::Finished) {
                    Self::Direct(value) => value,
                    _ => unreachable!(), // guarded by match above
                };

                Poll::Ready(ret)
            }
            // SAFETY: `fut` is pinned as `self` is (structual projection)
            Self::Deferred(fut) => {
                if LIKELY_SYNC {
                    core::hint::cold_path()
                }
                unsafe { Pin::new_unchecked(fut) }.poll(cx)
            }
            Self::Finished => panic!("future polled after completion"),
        }
    }
}

pub type DynAsyncMethod<T, const LIKELY_SYNC: bool = false> =
    AsyncMethod<Pin<Box<dyn Future<Output = T>>>, LIKELY_SYNC>;

// TODO
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

// Send variants used by `#[shared]` interfaces so erased async methods can be
// awaited across threads (e.g. inside `tokio::spawn`).
pub type BoxFutureSend<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub type DynAsyncMethodSend<T, const LIKELY_SYNC: bool = false> =
    AsyncMethod<Pin<Box<dyn Future<Output = T> + Send>>, LIKELY_SYNC>;

impl<F: Future + 'static, const LIKELY_SYNC: bool> AsyncMethod<F, LIKELY_SYNC>
where
    F::Output: Unpin,
{
    pub fn box_dynamic(self) -> DynAsyncMethod<F::Output, LIKELY_SYNC> {
        match self {
            Self::Deferred(fut) => DynAsyncMethod::Deferred(Box::pin(fut)),
            Self::Direct(output) => DynAsyncMethod::Direct(output),
            Self::Finished => DynAsyncMethod::Finished,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::{Ready, ready};
    use std::task::Waker;

    // `Ready<i32>` is `Unpin`, so the whole `AsyncMethod` is `Unpin` and can be
    // polled through a safe `Pin::new` — no need to reproduce the unsafe projection.
    type Am = AsyncMethod<Ready<i32>, false>;

    fn cx() -> Context<'static> {
        Context::from_waker(Waker::noop())
    }

    #[test]
    fn direct_and_deferred_resolve_to_their_value() {
        let mut direct = Am::Direct(42);
        assert_eq!(Pin::new(&mut direct).poll(&mut cx()), Poll::Ready(42));
        assert!(matches!(direct, AsyncMethod::Finished));

        let mut deferred = Am::Deferred(ready(7));
        assert_eq!(Pin::new(&mut deferred).poll(&mut cx()), Poll::Ready(7));
    }

    #[test]
    #[should_panic(expected = "future polled after completion")]
    fn finished_panics_on_repoll() {
        let mut am = Am::Direct(1);
        let _ = Pin::new(&mut am).poll(&mut cx());
        let _ = Pin::new(&mut am).poll(&mut cx());
    }

    #[test]
    fn box_dynamic_preserves_the_state() {
        assert!(matches!(
            Am::Direct(5).box_dynamic(),
            DynAsyncMethod::Direct(5)
        ));
        assert!(matches!(
            Am::Finished.box_dynamic(),
            DynAsyncMethod::Finished
        ));

        let mut deferred = Am::Deferred(ready(9)).box_dynamic();
        assert_eq!(Pin::new(&mut deferred).poll(&mut cx()), Poll::Ready(9));
    }
}
