use plug::plug;
use test_iface::Greeter;

mod en {
    use super::Greeter;
    use plug::plug;

    pub struct En;

    #[plug("en")]
    impl Greeter::Interface for En {
        fn instance() -> Greeter::Object {
            En.into()
        }
        async fn greet(&self, name: String) -> String {
            format!("Hello {name}")
        }
    }
}

mod fr {
    use super::Greeter;
    use plug::plug;

    pub struct Fr;

    #[plug("fr")]
    impl Greeter::Interface for Fr {
        fn instance() -> Greeter::Object {
            Fr.into()
        }
        async fn greet(&self, name: String) -> String {
            format!("Bonjour {name}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block_on<F: Future>(fut: F) -> F::Output {
        let mut fut = std::pin::pin!(fut);
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        loop {
            if let std::task::Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
                return v;
            }
        }
    }

    #[test]
    fn cross_crate_dispatch() {
        let g: Greeter::Object = en::En.into();
        assert_eq!(block_on(g.greet("ada".into())), "Hello ada");
        assert_eq!(Greeter::all().len(), 2);
        let tag = Greeter::parse_tag("fr").unwrap();
        assert_eq!(block_on(tag.instance().greet("ada".into())), "Bonjour ada");
    }

    #[test]
    fn cross_crate_async_futures_are_send() {
        fn assert_send<T: Send>(_: T) {}
        let g: Greeter::Object = en::En.into();
        assert_send(g.greet("ada".into()));
        let tag = Greeter::parse_tag("en").unwrap();
        assert_send(tag.instance());
    }

    #[test]
    fn remote_wire_types_are_public_cross_crate() {
        let _ = std::any::type_name::<test_iface::Echo::remote::Request>();
        let _ = std::any::type_name::<test_iface::Echo::remote::Response>();
    }
}
