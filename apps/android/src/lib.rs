//! Native Android APK entrypoint for OpenCode (Rune).
//!
//! Exports `JNI_OnLoad` via [`rune::android_main!`] so `OpencodeActivity` (`dev.rune.RuneActivity`)
//! hosts the GPU-accelerated `opencode_desktop` UI directly on Android `ANativeWindow` with touch,
//! IME, safe area insets, clipboard provider, and embedded Luau plugins.

use std::fs::File;
use std::io::{self, BufReader, BufWriter};

#[cfg(target_os = "android")]
mod tls_keys;

#[global_allocator]
static ALLOC: procwatch::alloc::Counting<opencode_desktop::OomGuard<mimalloc::MiMalloc>> =
    procwatch::alloc::Counting::new(opencode_desktop::OomGuard(mimalloc::MiMalloc));

#[allow(unsafe_code)]
unsafe extern "C" {
    fn mi_collect(force: bool);
}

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

/// Reclaims unused `mimalloc` pages safely under genuine Android memory pressure.
///
/// Avoids forcing `mi_collect(true)` on routine `TRIM_MEMORY_UI_HIDDEN` (20) app switches while
/// render/worker threads allocate concurrently; `MIMALLOC_PURGE_DELAY=100` handles routine purging.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_ai_opencode_rune_OpencodeActivity_nativeTrimMemory(
    _env: jni::EnvUnowned<'_>,
    _this: jni::objects::JObject<'_>,
    level: jni::sys::jint,
) {
    if level >= 80 {
        // SAFETY: `mi_collect(false)` performs a non-forced, thread-safe segment purge on critical pressure.
        unsafe {
            mi_collect(false);
        }
    }
}

/// Streams a Zstandard-compressed file (`src_path`) into `dst_path` using the already-linked
/// `zstd` (`libzstd` 1.5.7) native decoder so `opencode-engine.tar.zst` unpacks at C speed with
/// zero extra library bytes. Returns `true` on success.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_ai_opencode_rune_TarGzExtractor_nativeDecompressZstd(
    mut env: jni::EnvUnowned<'_>,
    _cls: jni::objects::JClass<'_>,
    src_path: jni::objects::JString<'_>,
    dst_path: jni::objects::JString<'_>,
) -> jni::sys::jboolean {
    let res = env
        .with_env(|env| -> jni::errors::Result<bool> {
            let src = src_path.try_to_string(env)?;
            let dst = dst_path.try_to_string(env)?;
            let ok = (|| -> io::Result<()> {
                let input = BufReader::with_capacity(65_536, File::open(&src)?);
                let mut decoder = zstd::stream::read::Decoder::new(input)?;
                let mut output = BufWriter::with_capacity(65_536, File::create(&dst)?);
                io::copy(&mut decoder, &mut output)?;
                io::Write::flush(&mut output)?;
                Ok(())
            })()
            .is_ok();
            Ok(ok)
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>();
    res
}

fn start() {
    opencode_desktop::run_native();
}

rune::android_main!(start);
