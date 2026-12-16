use plug::plug;

#[plug(dyn)]
trait Subsystem {
    type Config;

    fn constructor(config: Self::Config) -> Self;
    fn make(x: usize) -> Self;
    fn act(&self) -> usize;
    async fn fetch(&self) -> usize;
}

mod first_impl {
    use super::Subsystem;
    use plug::plug;

    pub struct Config {
        pub foo: usize,
    }

    pub struct FirstImpl {
        bar: usize,
    }

    #[plug]
    impl Subsystem::Interface for FirstImpl {
        type Config = Config;

        fn constructor(config: Self::Config) -> Subsystem::Object {
            Self { bar: config.foo }.into()
        }

        fn make(x: usize) -> Subsystem::Object {
            Self { bar: x }.into()
        }

        fn act(&self) -> usize {
            self.bar
        }

        async fn fetch(&self) -> usize {
            self.bar + 1
        }
    }
}

mod second_impl {
    use super::Subsystem;
    use plug::plug;

    pub struct SecondImpl {
        pub bar: usize,
    }

    #[plug]
    impl Subsystem::Interface for SecondImpl {
        type Config = ();

        fn constructor(_config: Self::Config) -> Subsystem::Object {
            Self { bar: 100 }.into()
        }

        fn make(x: usize) -> Subsystem::Object {
            Self { bar: x * 10 }.into()
        }

        fn act(&self) -> usize {
            self.bar
        }

        async fn fetch(&self) -> usize {
            self.bar + 2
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

fn main() {
    let config: Subsystem::Config = first_impl::Config { foo: 2 }.into();
    let instance = config.constructor();
    assert_eq!(instance.act(), 2);
    assert_eq!(block_on(instance.fetch()), 3);

    let tag = instance.current_tag();
    let made = tag.make(9);
    assert_eq!(made.act(), 9);

    let other: Subsystem::Object = second_impl::SecondImpl { bar: 5 }.into();
    assert_eq!(other.act(), 5);
    assert_eq!(block_on(other.fetch()), 7);
    assert_eq!(other.current_tag().make(4).act(), 40);

    let unit: Subsystem::Config = ().into();
    assert_eq!(unit.constructor().act(), 100);

    assert_eq!(Subsystem::all().len(), 2);

    println!("dynamic example ok");
}
