use plug::plug;

#[plug(implement::TestImpl)]
trait TestInterface {
    type Config: Clone;

    fn with_config(&self, config: Self::Config) -> usize;
    fn describe(config: Self::Config) -> usize;
}

mod implement {
    use super::TestInterface;
    use plug::plug;

    pub struct TestImpl {
        pub value: usize,
    }

    #[derive(Clone)]
    pub struct TestConfig {
        pub factor: usize,
    }

    #[plug]
    impl TestInterface::Interface for TestImpl {
        type Config = TestConfig;

        fn with_config(&self, config: TestConfig) -> usize {
            self.value * config.factor
        }

        fn describe(config: TestConfig) -> usize {
            config.factor
        }
    }
}

fn main() {
    let object: TestInterface::Object = implement::TestImpl { value: 6 }.into();
    let config: TestInterface::Config = implement::TestConfig { factor: 7 }.into();

    // The product type inherits the associated type's bounds as derives.
    let cloned = config.clone();
    assert_eq!(object.with_config(config), 42);
    assert_eq!(object.with_config(cloned), 42);

    let tag = TestInterface::Tag::parse("TestImpl").expect("valid tag");
    let config: TestInterface::Config = implement::TestConfig { factor: 5 }.into();
    assert_eq!(TestInterface::Object::describe(tag, config), 5);
}
