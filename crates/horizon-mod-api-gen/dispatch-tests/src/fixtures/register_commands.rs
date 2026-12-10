mod crate_root {
    // Dispatch fixtures isolate ordering; the game's tests cover who owns each usage.
    mod command {
        pub(crate) mod owners {
            pub(crate) fn own_usages<T>(_: &str, _: &[T], _: &mut Vec<T>) {}
        }
    }
}
