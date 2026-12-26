use plug::plug;

#[plug(dyn)]
#[shared]
#[inline = 16]
trait Store {
    type Config;

    fn from_config(cfg: Self::Config) -> Self;
    fn tagged(x: u64) -> Self;
    fn get(&self) -> u64;
    async fn doubled(&self) -> u64;
}

mod small {
    use super::Store;
    use plug::plug;

    pub struct Small {
        pub v: u64,
    }

    #[plug]
    impl Store::Interface for Small {
        type Config = u64;

        fn from_config(cfg: Self::Config) -> Store::Object {
            Small { v: cfg }.into()
        }
        fn tagged(x: u64) -> Store::Object {
            Small { v: x }.into()
        }
        fn get(&self) -> u64 {
            self.v
        }
        async fn doubled(&self) -> u64 {
            self.v * 2
        }
    }
}

mod large {
    use super::Store;
    use plug::plug;

    // Larger than the 16-byte inline capacity: exercises the heap fallback.
    pub struct Large {
        pub v: u64,
        pub pad: [u64; 8],
    }

    pub struct LargeConfig(pub u64);

    #[plug]
    impl Store::Interface for Large {
        type Config = LargeConfig;

        fn from_config(cfg: Self::Config) -> Store::Object {
            Large {
                v: cfg.0,
                pad: [0; 8],
            }
            .into()
        }
        fn tagged(x: u64) -> Store::Object {
            Large { v: x, pad: [0; 8] }.into()
        }
        fn get(&self) -> u64 {
            self.v + 1000 + self.pad[0]
        }
        async fn doubled(&self) -> u64 {
            self.v * 2 + 1000 + self.pad[0]
        }
    }
}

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

fn assert_send_sync<T: Send + Sync>() {}

#[test]
fn shared_carriers_are_send_sync() {
    assert_send_sync::<Store::Object>();
    assert_send_sync::<Store::Config>();
}

#[test]
fn shared_async_futures_are_send() {
    fn assert_send<T: Send>(_: T) {}
    let s: Store::Object = small::Small { v: 7 }.into();
    assert_send(s.doubled());
    let tag = Store::parse_tag("Small").unwrap();
    assert_send(tag.tagged(3));
}

#[test]
fn dispatch_selects_the_right_impl() {
    let s: Store::Object = small::Small { v: 7 }.into();
    assert_eq!(s.get(), 7);
    assert_eq!(block_on(s.doubled()), 14);

    let l: Store::Object = large::Large { v: 7, pad: [0; 8] }.into();
    assert_eq!(l.get(), 1007);
    assert_eq!(block_on(l.doubled()), 1014);

    // tag-dispatched statics resolve per impl
    assert_eq!(s.current_tag().tagged(3).get(), 3);
    assert_eq!(l.current_tag().tagged(3).get(), 1003);

    // assoc-dispatched statics unwrap the erased container per impl
    let cs: Store::Config = 9u64.into();
    assert_eq!(cs.from_config().get(), 9);
    let cl: Store::Config = large::LargeConfig(9).into();
    assert_eq!(cl.from_config().get(), 1009);

    assert_eq!(Store::all().len(), 2);
}

#[test]
fn tag_parse_interns_to_canonical_tags() {
    let s: Store::Object = small::Small { v: 1 }.into();
    let parsed = Store::parse_tag("Small").unwrap();
    assert!(parsed == s.current_tag());
    assert!(Store::parse_tag("Missing").is_err());
}

#[plug(dyn)]
trait Defaulted {
    type C = u32;
    fn make(c: Self::C) -> Self;
    fn get(&self) -> u32;
}

mod defaulted_impl {
    use super::Defaulted;
    use plug::plug;

    pub struct D(pub u32);

    #[plug]
    impl Defaulted::Interface for D {
        // `type C` is omitted: the interface default must arrive through the meta.
        fn make(c: Self::C) -> Defaulted::Object {
            D(c).into()
        }
        fn get(&self) -> u32 {
            self.0
        }
    }
}

#[test]
fn assoc_default_is_applied_when_impl_omits_it() {
    let c: Defaulted::C = 5u32.into();
    assert_eq!(c.make().get(), 5);
}
