fn main() {
    divan::main();
}

macro_rules! dispatch_suite {
    ($group:ident, $iface:ident, $target:ident, [$($attr:tt)*], $($impl:ident),+ $(,)?) => {
        mod $group {
            use divan::{Bencher, black_box};
            use plug::plug;

            #[$($attr)*]
            trait $iface {
                fn value(&self) -> u64;
                fn add(&self, x: u64) -> u64;
            }

            $(
                struct $impl {
                    state: u64,
                }

                #[plug]
                impl $iface::Interface for $impl {
                    fn value(&self) -> u64 {
                        self.state
                    }

                    fn add(&self, x: u64) -> u64 {
                        self.state.wrapping_add(x)
                    }
                }
            )+

            fn object() -> $iface::Object {
                $target { state: black_box(7) }.into()
            }

            #[divan::bench]
            fn value(b: Bencher) {
                b.with_inputs(object).bench_values(|o| {
                    let o = black_box(o);
                    black_box(o.value())
                });
            }

            #[divan::bench]
            fn add(b: Bencher) {
                b.with_inputs(object).bench_values(|o| {
                    let o = black_box(o);
                    black_box(o.add(black_box(3)))
                });
            }
        }
    };
}

dispatch_suite!(direct, Iface, C3, [plug(C0, C1, C2, C3)], C0, C1, C2, C3);

// dispatch_suite!(dynamic, Iface, C3, [plug(dyn)], C0, C1, C2, C3);

mod concrete {
    use divan::{Bencher, black_box};

    struct Impl {
        state: u64,
    }

    impl Impl {
        fn value(&self) -> u64 {
            self.state
        }

        fn add(&self, x: u64) -> u64 {
            self.state.wrapping_add(x)
        }
    }

    fn object() -> Impl {
        Impl {
            state: black_box(7),
        }
    }

    #[divan::bench]
    fn value(b: Bencher) {
        b.with_inputs(object).bench_values(|o| {
            let o = black_box(o);
            black_box(o.value())
        });
    }

    #[divan::bench]
    fn add(b: Bencher) {
        b.with_inputs(object).bench_values(|o| {
            let o = black_box(o);
            black_box(o.add(black_box(3)))
        });
    }
}
