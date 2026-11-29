//! Native Android APK entrypoint for OpenCode (Rune).
//!
//! Exports `JNI_OnLoad` via [`rune::android_main!`] so `OpencodeActivity` (`dev.rune.RuneActivity`)
//! hosts the GPU-accelerated `opencode_desktop` UI directly on Android `ANativeWindow` with touch,
//! IME, safe area insets, clipboard provider, and embedded Luau plugins.

#[global_allocator]
static ALLOC: procwatch::alloc::Counting<opencode_desktop::OomGuard<mimalloc::MiMalloc>> =
    procwatch::alloc::Counting::new(opencode_desktop::OomGuard(mimalloc::MiMalloc));

/// Initializes `rustls-platform-verifier` with the Android `Application` context before Rune starts.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_ai_opencode_rune_OpencodeActivity_nativeInitTls(
    mut env: jni::EnvUnowned<'_>,
    _this: jni::objects::JObject<'_>,
    context: jni::objects::JObject<'_>,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        rustls_platform_verifier::android::init_with_env(env, context)
    })
    .resolve::<jni::errors::ThrowRuntimeExAndDefault>();
}

fn start() {
    opencode_desktop::run_native();
}

rune::android_main!(start);
