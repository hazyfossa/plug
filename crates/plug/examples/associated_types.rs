use plug::plug;

use crate::TestInterface::Interface;

#[plug(implement::TestImpl)]
trait TestInterface {
    type Config: Clone = DefaultConfig;

    fn construct(config: Self::Config) -> Self;
    fn value(&self) -> usize;
}

#[derive(Clone)]
pub struct DefaultConfig {
    pub factor: usize,
}

mod implement {
    use super::{DefaultConfig, TestInterface};
    use plug::plug;

    pub struct TestImpl {
        value: usize,
    }

    #[plug]
    impl TestInterface::Interface for TestImpl {
        fn construct(config: Self::Config) -> TestInterface::Object {
            Self {
                value: 2 * config.factor,
            }
            .into()
        }

        fn value(&self) -> usize {
            self.value
        }
    }
}

fn main() {
    let config = DefaultConfig { factor: 2 };
    let object = implement::TestImpl::construct(config);
    let _ = object.value();
}
