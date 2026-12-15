use plug::plug;

#[plug(implement::Impl)]
trait Test {
    type Config;

    fn constructor(config: Self::Config) -> Self;
    fn label() -> &'static str;
    async fn foo(&self) -> bool;
    const fn bar(&self) -> &String;
}

mod implement {
    use super::Test;
    use plug::plug;

    pub struct Config {
        pub foo: usize,
    }

    pub struct Impl {
        bar: String,
    }

    #[plug]
    impl Test::Interface for Impl {
        type Config = Config;

        fn constructor(config: Self::Config) -> Test::Object {
            Self {
                bar: config.foo.to_string(),
            }
            .into()
        }

        fn label() -> &'static str {
            "Impl"
        }

        async fn foo(&self) -> bool {
            self.bar == "1"
        }

        #[plug(const)]
        fn bar(&self) -> &String {
            &self.bar
        }
    }
}

#[allow(unused)]
async fn do_something() {
    let config: Test::Config = implement::Config { foo: 2 }.into();

    // Methods are stateful on their determinant: the associated product here
    let x = config.constructor();

    // Tag-dispatched methods live on Tag
    let tag = Test::Tag::parse("Impl").expect("Provided invalid tag");
    let label = tag.label();

    let a = x.bar();
    let b = x.foo().await;
}

fn main() {}
