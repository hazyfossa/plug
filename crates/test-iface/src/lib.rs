use plug::plug;

#[plug(dyn)]
#[shared]
#[export]
pub trait Greeter {
    fn instance() -> Self;
    async fn greet(&self, name: String) -> String;
}

#[plug(echo_impl::EchoImpl)]
#[remote]
pub trait Echo {
    async fn echo(&self, x: String) -> String;
}

pub mod echo_impl {
    use super::Echo;
    use plug::plug;

    pub struct EchoImpl;

    #[plug]
    impl Echo::Interface for EchoImpl {
        async fn echo(&self, x: String) -> String {
            x
        }
    }
}