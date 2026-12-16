use plug::plug;

#[plug(first_impl::FirstImpl, second_impl::SecondImpl)]
trait Subsystem {
    type Config;

    fn constructor(config: Self::Config) -> Self;
    const fn act(&self);
}

mod first_impl {
    use super::Subsystem;
    use plug::plug;

    pub struct Config {
        pub foo: usize,
    }

    pub struct FirstImpl {
        bar: String,
    }

    #[plug]
    impl Subsystem::Interface for FirstImpl {
        type Config = Config;

        fn constructor(config: Self::Config) -> Subsystem::Object {
            Self {
                bar: config.foo.to_string(),
            }
            .into()
        }

        const fn act(&self) {
            let _ = self.bar;
        }
    }
}

mod second_impl {
    use plug::plug;

    use crate::Subsystem;

    pub struct SecondImpl {}

    #[plug]
    impl Subsystem::Interface for SecondImpl {
        type Config = ();

        fn constructor(_config: Self::Config) -> Subsystem::Object {
            Self {}.into()
        }

        const fn act(&self) {}
    }
}

fn main() {
    let config: Subsystem::Config = first_impl::Config { foo: 2 }.into();
    let instance = config.constructor(); // This will automatically dispatch via first_impl::Impl
    instance.act();
}
