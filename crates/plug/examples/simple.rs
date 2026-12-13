use plug::plug;

#[plug(implement::Impl)]
trait Test {
    type Config;

    fn constructor(config: Self::Config) -> Self;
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
    let user_input = "TestImpl";
    let tag = Test::Tag::parse(user_input).expect("Provided invalid tag");
    let config = implement::Config { foo: 2 }.into();

    let x = Test::Object::constructor(tag, config);

    let a = x.bar();
    let b = x.foo().await;
}

fn main() {}
