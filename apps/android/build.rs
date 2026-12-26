fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        for sym in [
            "pthread_key_create",
            "pthread_key_delete",
            "pthread_getspecific",
            "pthread_setspecific",
        ] {
            println!("cargo:rustc-cdylib-link-arg=-Wl,--wrap={sym}");
        }
    }
}
