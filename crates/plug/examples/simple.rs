use plug::plug;

#[plug(implement::TestImpl)]
trait Test {
    fn constructor() -> Self;
    async fn foo(&self) -> bool;
    const fn bar(&self) -> usize;
}

mod implement {
    use super::Test;
    use plug::plug;

    pub struct TestImpl {
        a: String,
        b: String,
    }

    #[plug]
    impl Test::Interface for TestImpl {
        fn constructor() -> Test::Object {
            Self {
                a: String::new(),
                b: String::new(),
            }
            .into()
        }

        async fn foo(&self) -> bool {
            self.a == "foo"
        }

        #[plug(const)]
        fn bar(&self) -> usize {
            self.b.len()
        }
    }
}

#[allow(unused)]
async fn do_something() {
    let user_input = "TestImpl";
    let tag = Test::Tag::parse(user_input).expect("Provided invalid tag");

    let x = Test::Object::constructor(tag);

    let a = x.bar();
    let b = x.foo().await;
}

fn main() {}
