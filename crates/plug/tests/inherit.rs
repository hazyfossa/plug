use plug::plug;

// Direct parent: the child reuses the parent's impls and adds a method.
#[plug(first::First, second::Second)]
trait Base {
    type Config;
    fn make(cfg: Self::Config) -> Self;
    fn value(&self) -> u64;
}

#[plug(inherit(Base))]
trait Derived {
    type Config;
    fn make(cfg: Self::Config) -> Self;
    fn value(&self) -> u64;
    fn doubled(&self) -> u64;
}

mod first {
    use super::{Base, Derived};
    use plug::plug;

    pub struct First(pub u64);

    #[plug]
    impl Base::Interface for First {
        type Config = u64;
        fn make(cfg: Self::Config) -> Base::Object {
            First(cfg).into()
        }
        fn value(&self) -> u64 {
            self.0
        }
    }

    #[plug]
    impl Derived::Interface for First {
        type Config = u64;
        fn make(cfg: Self::Config) -> Derived::Object {
            First(cfg).into()
        }
        fn value(&self) -> u64 {
            self.0
        }
        fn doubled(&self) -> u64 {
            self.0 * 2
        }
    }
}

mod second {
    use super::{Base, Derived};
    use plug::plug;

    pub struct Second(pub u64);
    pub struct Cfg(pub u64);

    #[plug]
    impl Base::Interface for Second {
        type Config = Cfg;
        fn make(cfg: Self::Config) -> Base::Object {
            Second(cfg.0 + 100).into()
        }
        fn value(&self) -> u64 {
            self.0
        }
    }

    #[plug]
    impl Derived::Interface for Second {
        type Config = Cfg;
        fn make(cfg: Self::Config) -> Derived::Object {
            Second(cfg.0 + 100).into()
        }
        fn value(&self) -> u64 {
            self.0
        }
        fn doubled(&self) -> u64 {
            self.0 * 2
        }
    }
}

#[test]
fn direct_inherit_dispatches_to_parent_impls() {
    let cfg: Derived::Config = 7u64.into();
    assert!(cfg.current_tag() == Derived::parse_tag("First").unwrap());
    let obj = cfg.make();
    assert_eq!(obj.value(), 7);
    assert_eq!(obj.doubled(), 14);
    assert!(obj.current_tag() == Derived::parse_tag("First").unwrap());

    let cfg2: Derived::Config = second::Cfg(7).into();
    assert_eq!(cfg2.make().value(), 107);
    assert_eq!(Derived::all().len(), 2);
}

#[test]
fn direct_inherit_from_parent_object() {
    let cfg: Base::Config = 9u64.into();
    assert_eq!(cfg.make().value(), 9);

    let base: Base::Object = first::First(5).into();
    assert_eq!(base.value(), 5);
    let derived: Derived::Object = base.into();
    assert_eq!(derived.value(), 5);
    assert_eq!(derived.doubled(), 10);

    let base2: Base::Object = second::Second(5).into();
    let derived2: Derived::Object = base2.into();
    assert_eq!(derived2.value(), 5);
}

// FromMod parent: product variants are named after the modules, so the child
// must reuse the parent's resolved markers verbatim for From to line up.
#[plug(mod(fmod_a, fmod_b))]
trait ModBase {
    fn value(&self) -> u64;
}

#[plug(inherit(ModBase))]
trait ModDerived {
    fn value(&self) -> u64;
    fn doubled(&self) -> u64;
}

mod fmod_a {
    use super::{ModBase, ModDerived};
    use plug::plug;

    pub struct A(pub u64);

    #[plug]
    impl ModBase::Interface for A {
        fn value(&self) -> u64 {
            self.0
        }
    }

    #[plug]
    impl ModDerived::Interface for A {
        fn value(&self) -> u64 {
            self.0
        }
        fn doubled(&self) -> u64 {
            self.0 * 2
        }
    }
}

mod fmod_b {
    use super::{ModBase, ModDerived};
    use plug::plug;

    pub struct B(pub u64);

    #[plug]
    impl ModBase::Interface for B {
        fn value(&self) -> u64 {
            self.0 + 1000
        }
    }

    #[plug]
    impl ModDerived::Interface for B {
        fn value(&self) -> u64 {
            self.0 + 1000
        }
        fn doubled(&self) -> u64 {
            self.0 * 2
        }
    }
}

#[test]
fn from_mod_inherit_from_parent_object() {
    let base: ModBase::Object = fmod_a::A(3).into();
    assert_eq!(base.value(), 3);
    let derived: ModDerived::Object = base.into();
    assert_eq!(derived.value(), 3);
    assert_eq!(derived.doubled(), 6);
    assert!(derived.current_tag() == ModDerived::parse_tag("A").unwrap());

    let base2: ModBase::Object = fmod_b::B(3).into();
    let derived2: ModDerived::Object = base2.into();
    assert_eq!(derived2.value(), 1003);
}

// Dyn parent: the child performs dyn dispatch and recovers the concrete impl
// from the parent's erased Object through the Any escape hatch.
#[plug(dyn)]
trait DynBase {
    fn make(x: u64) -> Self;
    fn value(&self) -> u64;
}

#[plug(inherit(DynBase))]
trait DynDerived {
    fn make(x: u64) -> Self;
    fn value(&self) -> u64;
    fn doubled(&self) -> u64;
}

mod dfirst {
    use super::{DynBase, DynDerived};
    use plug::plug;

    pub struct DFirst(pub u64);

    #[plug]
    impl DynBase::Interface for DFirst {
        fn make(x: u64) -> DynBase::Object {
            DFirst(x).into()
        }
        fn value(&self) -> u64 {
            self.0
        }
    }

    #[plug]
    impl DynDerived::Interface for DFirst {
        fn make(x: u64) -> DynDerived::Object {
            DFirst(x).into()
        }
        fn value(&self) -> u64 {
            self.0
        }
        fn doubled(&self) -> u64 {
            self.0 * 2
        }
    }
}

mod dsecond {
    use super::{DynBase, DynDerived};
    use plug::plug;

    pub struct DSecond(pub u64);

    #[plug]
    impl DynBase::Interface for DSecond {
        fn make(x: u64) -> DynBase::Object {
            DSecond(x).into()
        }
        fn value(&self) -> u64 {
            self.0 + 1000
        }
    }

    #[plug]
    impl DynDerived::Interface for DSecond {
        fn make(x: u64) -> DynDerived::Object {
            DSecond(x).into()
        }
        fn value(&self) -> u64 {
            self.0 + 1000
        }
        fn doubled(&self) -> u64 {
            self.0 * 2
        }
    }
}

#[test]
fn dyn_inherit_dispatches() {
    let obj: DynDerived::Object = dfirst::DFirst(3).into();
    assert_eq!(obj.value(), 3);
    assert_eq!(obj.doubled(), 6);

    let made = obj.current_tag().make(9);
    assert_eq!(made.value(), 9);
    assert_eq!(DynDerived::all().len(), 2);
}

#[test]
fn dyn_inherit_from_parent_object() {
    let base: DynBase::Object = dfirst::DFirst(5).into();
    let derived: DynDerived::Object = base.into();
    assert_eq!(derived.value(), 5);
    assert_eq!(derived.doubled(), 10);

    let base2: DynBase::Object = dsecond::DSecond(5).into();
    let derived2: DynDerived::Object = base2.into();
    assert_eq!(derived2.value(), 1005);
    assert_eq!(derived2.doubled(), 10);
}